# Desktop App Architecture with Rust, JS, Native WebView & Plugin Ecosystem

## Project Decisions (Argoptic — plugin destekli, cross-platform masaüstü platformu)
- **Frontend:** React
- **Embedded server:** axum, en baştan kurulacak (log/metrik streaming, subprocess plugin'ler ve dış HTTP erişimi için WebSocket/HTTP esnekliği hedefleniyor)
- **Plugin isolation:** Wasm, sandbox'lı veri/iş mantığı için (host capability-based erişim verir); UI render için JS/iframe katmanı ayrı tutulacak — Wasm DOM'a erişemez. Çalışma zamanı izolasyonu **out-of-process** (ayrı plugin-host process'i) olacak — detay için bkz. "4.3 Wasm Çalışma Zamanı İzolasyonu" bölümü.
- **Design system (karar verildi; host shell temel kurulumu PR #11'de yapıldı — Base UI primitives + `base-nova` style preset, Tailwind v4):** shadcn/ui en güçlü aday (host React shell için kaynak-kopyalama modeliyle, bkz. Issue #9). Plugin UI'larına dağıtım ve "sadece design system" kuralının uygulanma şekli artık karara bağlandı — bkz. "4.7 Design System Dağıtımı — Plugin Iframe'lerine Nasıl Ulaşıyor". Component seçimi/kullanımı, spacing, a11y kuralları için bkz. `design-guidelines.md` (bu dosya sadece teknik/yapısal kararları tutar, görsel/kullanım kararları orada).

---

## 1. Framework Choice: Tauri v2
To build a cross-platform desktop app using Rust for the backend and JavaScript/TypeScript (React, Vue, Svelte, Solid, Vanilla JS) for the frontend **without** bundling Chromium (like Electron):
- **Renderer:** Uses the OS's native WebView (`wry` under the hood: WebView2 on Windows, WKWebView on macOS, WebKitGTK on Linux), keeping binary sizes small (~3–10 MB).
- **Frontend Freedom:** Supports standard JS/TS toolchains, CSS frameworks (e.g., Tailwind), and browser DevTools.
- **IPC Bridge:** Exposes Rust functions via `#[tauri::command]` and calls them from JS using `invoke()`.

### Quick Start
```bash
npm create tauri-app@latest
cd your-app-name
npm install
npm run tauri dev
```

---

## 2. Running an Embedded HTTP Server Inside Rust
You can embed a Rust HTTP server (`axum` or `actix-web`) inside the desktop app to serve frontend assets or provide REST/WebSocket/SSE endpoints.

### Option A: Tauri + Embedded Axum/Actix Server (Recommended)
- Spawn the async HTTP server inside Tauri's `setup` hook on `127.0.0.1:0` (letting the OS assign a free port).
- Keep Tauri's native window management, menus, system tray, file dialogs, and app installers (`.msi`, `.dmg`, `.deb`, `.AppImage`) while communicating with your backend over localhost HTTP/WebSockets.

### Option B: Minimal DIY (`wry` + `tao` + `axum`)
- **`tao`:** Creates the native OS window and event loop.
- **`wry`:** Attaches the OS native WebView pointed at `http://127.0.0.1:<port>`.
- **`axum`:** Serves compiled static JS/HTML/CSS assets (e.g., via `rust-embed`) and API endpoints.

### Security Best Practices for Localhost Servers
- Always bind to **`127.0.0.1`** (loopback), never `0.0.0.0`.
- Generate a per-launch random auth token passed to the frontend so other local processes cannot call your local API.

---

## 3. Building a Plugin Ecosystem

### Compile-Time Plugins (Tauri's Built-In System)
- Tauri's native plugin system (`tauri::plugin::Builder`) bundles a Rust crate + JS bindings + permissions.
- **Best for:** Modularizing your own codebase or sharing reusable libraries at compile time.
- **Limitation:** End-users cannot install new Rust Tauri plugins at runtime without recompiling the app.

### Runtime Plugins (User-Installable Ecosystem)
To let end-users install third-party extensions dynamically (like VS Code or Obsidian), layer one of these models on top of Tauri and your embedded HTTP server:

1. **JavaScript / Frontend Plugins (UI & Workflows)**
   - Serve third-party `.js` bundles from a local `~/.your-app/plugins/` directory via your embedded HTTP server (`http://127.0.0.1:<port>/plugins/<id>/`).
   - Expose a controlled frontend API (e.g., `window.AppAPI`) or isolate untrusted plugins inside sandboxed `<iframe>`s / Web Workers using `postMessage`.
2. **WebAssembly (Wasm) Plugins (`wasmtime` or `extism`)**
   - Load `.wasm` modules compiled from Rust, Go, C++, or AssemblyScript at runtime.
   - Cross-platform, near-native speed, and strictly sandboxed by default.
3. **Subprocess / JSON-RPC Plugins**
   - Run external binaries or scripts (Node.js, Python, Rust) that communicate with your Rust core via `stdin`/`stdout` or local HTTP/WebSockets.

---

## 4. Plugin Sandboxing Architecture

### 4.1 Disk Üzerindeki Klasör Yapısı
Plugin'ler kullanıcı veri dizininde, versiyon başına ayrı klasörde tutulur — bu sayede eski versiyonlar rollback için saklanabilir ve aktif versiyon tek bir symlink/pointer ile seçilir:

```
~/.argoptic/
└── plugins/
    └── <plugin-id>/
        ├── active -> versions/1.2.0/        # sembolik link (yoksa config'te "active_version" alanı)
        └── versions/
            ├── 1.1.0/
            │   ├── manifest.json
            │   ├── module.wasm
            │   ├── ui/                       # opsiyonel JS/HTML UI bundle
            │   │   ├── index.html
            │   │   └── bundle.js
            │   └── assets/
            └── 1.2.0/
                ├── manifest.json
                ├── module.wasm
                ├── ui/
                └── assets/
└── plugin-data/
    └── <plugin-id>/                          # her plugin'in izole, kalıcı storage namespace'i
        └── store.sqlite (veya kv dosyası)
```

- **Neden versiyon alt klasörü:** Aynı plugin'in iki versiyonu aynı anda diskte durabilir; güncelleme sırasında eski versiyon "activation" değişene kadar silinmez, böylece başarısız bir güncelleme kolayca geri alınır.
- **`plugin-data/` ayrı tutulur** (versiyon klasörlerinden bağımsız) çünkü kullanıcı verisi versiyon güncellemesinde kaybolmamalı.

### 4.2 Plugin Manifest Formatı
```json
{
  "id": "com.example.pod-metrics",
  "version": "1.2.0",
  "name": "Pod Metrics",
  "entry": {
    "wasm": "module.wasm",
    "ui": "ui/index.html"
  },
  "permissions": {
    "filesystem": [],
    "network": {
      "allow_fetch": true,
      "allowed_hosts": ["api.example.com"]
    },
    "host_functions": ["host_log", "host_fetch", "host_kube_watch"],
    "storage_scope": "own"
  }
}
```
- `permissions.filesystem`: boş liste = dosya sistemine hiç erişim yok; gerekirse izinli path prefix'leri buraya eklenir (varsayılan: kapalı).
- `permissions.host_functions`: plugin'in çağırabileceği host-function'ların allowlist'i — manifest'te olmayan bir fonksiyonu extism Wasm modülü import edemez.
- `storage_scope: "own"`: plugin sadece kendi `plugin-data/<plugin-id>/` dizinine erişebilir, başka plugin'in verisine asla erişemez.

### 4.3 Wasm Çalışma Zamanı İzolasyonu — Out-of-Process Plugin Host (ZORUNLU karar)
Wasm'ın kendi memory-safety sandbox'ı yeterli görülmedi — **her plugin kendi OS process'inde** çalışacak. Gerekçe: wasmtime/extism runtime'ının kendisinde çıkabilecek bir escape bug'ı, veya plugin-host'un kontrolsüz CPU/handle tüketimi, ana Tauri/UI process'ini hiçbir şekilde etkilememeli. Bu, VS Code'un extension host modeliyle aynı prensip.

**Süreç modeli:**
- Ayrı, ince bir binary: `plugin-host` (aynı Cargo workspace'inde `src-tauri/src/bin/plugin-host.rs` veya bağımsız crate). Tek işi: tek bir plugin'in manifest + `.wasm`'ını yükleyip extism üzerinden çalıştırmak, parent process ile stdio üzerinden JSON-RPC konuşmak.
- Ana process, her **aktif plugin-id** için `plugin-host.exe --plugin-dir <versions/x.y.z>` komutunu `std::process::Command` ile spawn eder (stdin/stdout pipe, stderr `host_log`'a yönlendirilir). Çağrı başına değil, plugin aktifken kalıcı — Wasm instance sıcak tutulur, spawn overhead'i tekrarlanmaz.
- Ana process `HashMap<PluginId, PluginHostHandle>` tutar: child process handle + stdin writer + `request_id -> oneshot channel` map'i (yanıtları eşlemek için) + stdout'u satır satır okuyan bir reader task.

**IPC protokolü:** Newline-delimited JSON-RPC 2.0 (LSP'nin kullandığı modele benzer, framing basit):
- Host → plugin-host: `{"method":"plugin.call","params":{"fn":"getMetrics","args":[...]},"id":N}`
- plugin-host → Host: `{"method":"host.invoke","params":{"fn":"host_fetch","args":[...]},"id":N}` — **izin kontrolü hâlâ ana process'te** yapılır (manifest tek doğruluk kaynağı orada yaşar); plugin-host'un kendisi bile izinsiz bir host-function'a cevap alamaz.
- plugin-host → Host: `{"method":"plugin.log","params":{...}}` (notification, id yok)

**OS-seviyesi kaynak sınırları (extism'in epoch/memory limitine ek, ikinci savunma hattı):**
- Windows **Job Object**: `JOB_OBJECT_LIMIT_PROCESS_MEMORY`, CPU rate limiti, `JOB_OBJECT_LIMIT_ACTIVE_PROCESS=1` (plugin-host'un kendi alt process spawn etmesini engeller). `windows` crate ile uygulanır.
- İleri sertleştirme (faz 2): plugin-host'u restricted token / low-integrity-level altında çalıştırmak — Wasm sandbox'ı bir şekilde kaçarsa bile dosya sistemi/registry erişimini OS seviyesinde kapatır.
- **Watchdog:** extism'in iç epoch-timeout'u plugin-host içindeki tek bir Wasm çağrısını sınırlar; ana process ayrıca IPC isteklerine kendi timeout'unu koyar (plugin-host'un kendisi donarsa/yanıt vermezse bu yakalar). Aşımda: process `TerminateProcess`/job-kill ile öldürülür, plugin "unhealthy" işaretlenir, backoff ile yeniden spawn edilir; max-restart-count aşılırsa kullanıcıya hata gösterilir.
- Uygulama kapanışında tüm plugin-host child'larına kill sinyali + kısa timeout sonrası force-kill (orphan process kalmasın).
- Overhead notu: plugin-host çok ince bir binary (extism + JSON-RPC glue), Windows'ta process başına taban maliyeti küçük (~1-3MB) — onlarca aktif plugin'de bile kabul edilebilir.

### 4.4 JS/Iframe UI Sandbox'ı
- Plugin UI'ı axum üzerinden `http://127.0.0.1:<port>/plugins/<plugin-id>/` altında serve edilir (versiyon klasöründeki `ui/` dizini statik olarak sunulur).
- Ana React uygulaması plugin panelini `<iframe sandbox="allow-scripts" src="http://127.0.0.1:<port>/plugins/<id>/">` ile gömer; `allow-same-origin` **verilmez** (farklı origin + sandbox ile plugin, host'un cookie/localStorage'ına erişemez).
- CSP header'ı axum tarafında plugin route'una özel set edilir: `default-src 'none'; script-src 'self'; connect-src 'self'` — plugin UI'ı kendi origin'i dışına ağ isteği atamaz.
- **postMessage protokolü:** iframe sadece `window.parent.postMessage({type, requestId, payload}, hostOrigin)` ile host'a istek gönderebilir (örn. `{type: "call_wasm", fn: "getMetrics", args: [...]}`); ana process bu mesajı alır, ilgili plugin-id'nin **plugin-host child process'ine IPC üzerinden `plugin.call` isteği** olarak iletir, cevap geldiğinde `requestId` ile eşleştirip iframe'e geri yollar. İframe asla doğrudan Tauri `invoke()`'a, axum'un diğer route'larına, ya da plugin-host process'ine direkt erişemez — tek giriş noktası bu mesaj köprüsü, ana process her zaman aradaki tek otorite.

### 4.5 Uçtan Uca Akış (Örnek: `com.example.pod-metrics`)
4.1-4.5'teki parçaların birbirine nasıl bağlandığını somutlaştırmak için, tek bir plugin çağrısının baştan sona izlediği yol:

1. **Kurulum:** `~/.argoptic/plugins/com.example.pod-metrics/versions/1.0.0/` içine manifest+wasm+ui kopyalanır, `active` bu versiyona işaret eder. Henüz kod çalışmaz.
2. **Aktivasyon:** Panel açıldığında ana process manifest'i okuyup izinleri hafızaya alır, `plugin-host.exe` child process'ini spawn eder, Windows Job Object'e bağlar, stdin/stdout pipe'lar (IPC hattı burada açılır).
3. **Wasm yükleme:** plugin-host kendi extism runtime'ında `module.wasm`'ı instantiate eder — **1. sandbox katmanı**: Wasm kendi lineer belleği dışına çıkamaz, host process belleğini okuyamaz.
4. **UI render:** Ana React uygulaması `<iframe sandbox="allow-scripts" src=".../plugins/com.example.pod-metrics/">` açar, axum sıkı CSP ile `ui/index.html`'i servis eder — **2. sandbox katmanı**: farklı origin + sandbox, ana uygulamanın cookie/localStorage/DOM'una erişim yok.
5. **Normal çağrı:** Plugin UI `postMessage({type:"call_wasm", fn:"getMetrics", requestId})` gönderir → ana process `plugin.call` IPC isteği olarak plugin-host'a iletir.
6. **Dışarı çıkma isteği:** `getMetrics` bir API'ye erişmek için kendi socket açamaz, host'un verdiği `host_fetch`'i çağırmak zorunda — bu çağrı IPC ile ana process'e gider.
7. **Asıl güvenlik kapısı:** Ana process `host_fetch` isteğini manifest'teki `allowed_hosts` listesine karşı kontrol eder — izin kontrolü **kasıtlı olarak plugin-host'ta değil, ana process'te** (plugin-host, Wasm escape ihtimaline karşı daha az güvenilir kabul edilir).
8. **Dönüş:** Sonuç IPC → Wasm → JSON-RPC response → ana process `requestId` eşler → postMessage ile iframe'e döner.

**Kötü senaryolar nerede durur:**
- Sonsuz döngü → extism epoch/timeout (örn. 5s) çağrıyı keser.
- plugin-host donar/çöker → ana process'teki IPC watchdog yakalar, `TerminateProcess`, sadece o plugin "unhealthy" olur; diğer plugin'ler ayrı process oldukları için etkilenmez.
- UI token/route çalmaya çalışır → sandbox+farklı-origin+CSP nedeniyle JS ile denenemez, token URL'e hiç gömülmez.

### 4.6 Güvenlik Sınırları
- **axum endpoint auth:** Plugin UI route'ları (`/plugins/*`) için per-launch random token gerekmez (statik dosya servisi, salt okunur) ama plugin'in çağırabileceği API route'ları (`/api/*`) her istekte per-launch token header'ı ister — iframe bu token'ı postMessage üzerinden host'tan alır, doğrudan URL'e gömülmez (log/history leak riskini azaltır).
- **Plugin'ler arası izolasyon:** Her plugin kendi `plugin-data/<plugin-id>/` namespace'ine ve kendi plugin-host process'ine sahiptir (ayrı OS process = ayrı adres alanı); host-function implementasyonları her çağrıda çağıran plugin-id'yi bilir ve storage erişimini o id'ye kilitler — bir plugin başka bir plugin'in verisini sorgulayamaz, hatta aynı makinede çalışırken birbirinin process belleğini bile göremez.
- **Crash/hang recovery (process seviyesinde):** plugin-host process'i çökerse (OS tarafından raporlanan exit code) veya IPC watchdog timeout'u tetiklenirse, ana process sadece o child'ı kill edip "degraded" işaretler, UI'da hata gösterir; ana uygulama ve diğer plugin'lerin process'leri bundan tamamen izoledir — kesintisiz çalışır durumda kalır. Wasm seviyesindeki extism epoch-timeout bu sürecin ilk/iç savunma hattı, process watchdog ise dış/son hat.

### 4.7 Design System Dağıtımı — Plugin Iframe'lerine Nasıl Ulaşıyor (karar)

**Bağlam:** Bu bölüm, "Design system" karar özetinde açık bırakılan iki soruyu kapatır: (a) paylaşılan component bundle'ı plugin iframe'ine nasıl ulaşıyor, (b) "sadece design system kullanılabilir" kuralı teknik olarak mı yoksa convention ile mi uygulanıyor. Section 4.4'teki sandbox modeli (no `allow-same-origin`, `script-src 'self'`, `connect-src 'self'`) ve "plugin UI'ı keyfi HTML/JS/framework seçebilir" kararı (declarative-only model bilerek reddedildi, yaratıcılığı kısıtlamamak için) buradaki her iki kararın da sınırlarını çiziyor.

**(a) Dağıtım mekanizması — karar: axum üzerinden statik, framework-agnostic Web Components bundle'ı. npm paketi DEĞİL.**

- Yeni paket: repo köküne `design-system/` — shadcn/ui'nin ürettiği component'ler (aynı Tailwind token/tema seti, Issue #9'daki host-shell kurulumuyla görsel olarak aynı dil) burada **Lit (ya da sade Custom Elements) + Tailwind** ile framework-agnostic bir hedefe derlenir. Çıktı: `design-system/dist/bundle.js`, `design-system/dist/bundle.css`.
- axum, bu çıktıyı sabit bir route'tan statik servis eder: `GET http://127.0.0.1:<port>/design-system/v1/bundle.js` ve `.../v1/bundle.css`. Versiyon path'e gömülü (`v1`); breaking bir component API değişikliği gerektiğinde `v2` eklenir, `v1` donmuş halde bir süre daha servis edilmeye devam eder — yayınlanmış plugin'ler aniden kırılmaz, ama `v1`'e yeni component eklenmez (sadece kritik fix).
- Plugin yazarı kendi `ui/index.html`'inde şöyle referans verir:
  ```html
  <link rel="stylesheet" href="/design-system/v1/bundle.css">
  <script type="module" src="/design-system/v1/bundle.js"></script>
  <!-- kullanım: <arg-button variant="primary">Kaydet</arg-button> -->
  ```
  Bu istek plugin'in kendi origin'inden (`http://127.0.0.1:<port>/plugins/<id>/`) aynı host:port'a gittiği için **`'self'` kapsamında** — Section 4.4'teki CSP (`script-src 'self'`, `connect-src 'self'`) hiç gevşetilmiyor, yeni bir exception gerekmiyor.
- **Neden npm paketi değil:** shadcn/ui'nin kendi modeli zaten "CLI ile kaynağı projene kopyala", derlenmiş bir npm component paketi dağıtmıyor. Bunu plugin yazarlarına da dayatmak her plugin'in kendi build'inde Tailwind+Radix+React kurup derlemesini şart koşardı — framework seçimini React'e kilitler (Vue/Svelte/vanilla plugin yazarı dışarıda kalır) ve Section 5.3'teki CI denetiminde her plugin'in vendored kopyasının host'un orijinaliyle *aynı* olup olmadığını doğrulamak hash karşılaştırmasından çok daha karmaşık bir "kaynak eşitliği" kontrolü gerektirirdi. Tek host-servis edilen, framework-agnostic bundle "en küçük mimari" ilkesine daha uygun: tek derleme noktası, tek versiyon kaynağı, plugin tarafında sıfır ek build-toolchain zorunluluğu, herhangi bir JS stack'inden `<script>` ile kullanılabilir.
- Bu paket, host React uygulamasının kendi shadcn/ui kurulumundan (Issue #9 — React component kaynağı, doğrudan JSX import) **ayrı bir derleme hedefidir**; aynı tasarım token'larını paylaşır ama plugin'lerin tükettiği somut artifact derlenmiş Web Components'tir, React kaynak kodu değil.

**(b) "Sadece design system" kuralının uygulanması — karar: teknik DEĞİL, convention + CI soft-flag (review-gated).**

- CSP yalnızca script/style'ın *nereden* yüklendiğini kısıtlayabilir (`'self'` dışına çıkamaz) — ama `'self'` zaten plugin'in kendi `ui/` dizinindeki her dosyayı da kapsıyor. Yani plugin yazarı kendi CSS/JS dosyasını `'self'` altında serbestçe yazıp design-system'i hiç kullanmadan tamamen özel bir arayüz üretebilir; bunu CSP ile engellemek `style-src`/`script-src`'i plugin'in kendi dosyalarına da kapatmak demektir — ki bu "keyfi HTML/JS'e izin" kararını geçersiz kılıp declarative-only modele geri döner. Dolayısıyla **teknik zorlama, Section 4.4'ün temel önermesiyle (keyfi UI özgürlüğü) doğrudan çelişir** — bu nedenle seçilmedi.
- Bunun yerine Section 5.3'teki CI kontrol listesinin "iframe escape" kategorisine yeni bir **soft-flag** eklenir (hard-fail değil, insan review'i tetikler):
  - Statik tarama: `ui/` bundle'ında inline `style="..."` attribute kullanımı, `<style>` tag içinde design-system'in tanımlı custom-property/sınıf setinde olmayan ham hex/rgb renk literalleri, ve `design-system/v{N}/bundle.js`'in hiç import edilmemiş olması flag'lenir.
  - Hard-fail değil çünkü statik olarak "görsel tutarsızlık kötü niyetli mi yoksa meşru özel görselleştirme (ör. chart/canvas tabanlı özel widget)" ayırt edilemez — bu tür kullanım zaten "keyfi HTML/JS" kararının asıl motivasyonuydu.
  - Marketplace review sürecinde bu flag'ler insan reviewer'a görünür, değişiklik istenebilir ama registry publish'i API seviyesinde bloklamaz.
- **Kabul edilen risk:** Bir plugin yazarı isterse tamamen design-system dışı bir UI üretebilir; review bunu yakalayabilir ama garanti edilmiş bir teknik engel yok. Bu, "plugin geliştiricisinin yaratıcılığını kısıtlama" tercihiyle bilinçli bir trade-off — tutarlılık burada "nice to have" review kriteri, "hard güvenlik sınırı" değil. Section 4'teki güvenlik sınırları (sandbox/CSP/process izolasyonu) bu kararla hiçbir şekilde değişmiyor/gevşemiyor.

**Etkilenen modüller (implementasyon değil, kapsam notu):**
- Yeni paket: `design-system/` (Lit/Custom-Elements + Tailwind derleme hedefi; Issue #9'daki shadcn/ui kaynağıyla aynı tema token'larını kullanır).
- axum: `/plugins/*` route'una paralel, ayrı bir `/design-system/v1/*` statik route (CSP header'ı `/plugins/*` ile aynı kalır, değişmez).
- Section 5.3 CI kontrol listesine yeni soft-flag kuralı (`plugin-gate-action` güncellemesi) — ayrı `area:sdk` issue.
- `design-system-engineer` agent'ının sorumluluğu (CLAUDE.md): bu paketin kurulması, axum route wiring'i, component listesi dokümantasyonu.

### 4.8 Cross-Platform Strateji — Process Spawn, Path Doğrulama, OS Kaynak Limiti (karar, Issue #61)

**Bağlam:** README'nin "Current status"u ve mevcut test paketi şimdiye kadar yalnızca Windows'ta çalıştırılıp doğrulandı, ama proje tanımı ("cross-platform desktop platformu") buna rağmen macOS/Linux'u kapsıyor. Bu bölüm dört somut soruyu kapatır — hiçbiri section 4.3'ün Windows Job Object kararını geri almıyor veya gevşetmiyor, sadece onun yanına diğer platformlar için bir yer tutucu/abstraction ekliyor.

**(a) Process spawn — karar: ek bir şey gerekmiyor.** `plugin_lifecycle.rs` ve `src-tauri/src/bin/plugin-host.rs`, spawn/pipe/kill için `tokio::process::Command`/`Child` kullanıyor — bu tokio'nun kendi process API'si, üç platformda da aynı davranır. Kodda gördüğümüz tek platform dallanması `plugin_host_exe_path()` (`plugin_lifecycle.rs`): Windows'ta `.exe` uzantısı ekliyor, diğerlerinde eklemiyor — bu doğru ve zorunlu, dokunulmayacak. Testlerdeki `cfg!(windows)` dallanmaları (`pid_is_running`, `hanging_command`, `fake_host_fetch_plugin_command`) sadece fixture seçimi (`tasklist`/`cmd`/`powershell` vs `kill -0`/`sh`), üretim kodunu etkilemiyor. Sonuç: bu eksen zaten platform-agnostic, YAGNI gereği hiçbir ek soyutlama eklenmiyor.

**(b) Path ayracı / manifest doğrulama — karar: mevcut karakter whitelist'i aynen korunuyor, platforma göre gevşetilmiyor.** `manifest.rs`'teki `SafeRelativePath`/`PathSegment`, ayraç ayrıştırmasını elle yazılmış `\\`/`/` string kontrolüyle değil `Path::components()` (`Component::Normal/ParentDir/RootDir/Prefix`) ile yapıyor — zaten platform-agnostic, `std::path::Path`'in kendi platforma-özel ayrıştırmasına devrediliyor. `[A-Za-z0-9._-]` whitelist'i (issue #24) ise Windows-rezerve karakterleri de (`<>:"|?*`, ADS `:`) reddediyor — Unix'te bunlar path içinde teknik olarak zararsız. **Bu Unix için fazladan kısıtlama olarak kalacak, platforma özel gevşetme eklenmeyecek:** bir plugin paketi (manifest.json + .wasm + ui/) tek bir artifact olarak publish edilip her üç platforma aynı şekilde dağıtılıyor (Section 5); whitelist platforma göre değişseydi aynı manifest bir OS'ta geçerli, diğerinde geçersiz olurdu — plugin yazarının "bir kere yaz, her yerde kurulsun" beklentisini kırar ve Section 5.3'ün CI gate sonucunu hangi platformda çalıştığına bağlı hale getirirdi. Kazanç da yok: whitelist'teki karakter seti (harf/rakam/`.`/`_`/`-`) herhangi bir id/version/path için zaten yeterli. Tek, platform-bağımsız whitelist "en küçük mimari" ilkesine daha uygun — bu PR #53'te verilmiş kararın değişmediğinin, sadece cross-platform gerekçesinin de artık yazılı olduğunun teyidi.

**(c) OS-seviyesi kaynak limiti — karar: `ProcessResourceLimiter` trait + Windows Job Object (plan, #26) + diğer platformlar için no-op stub.** Section 4.3 Windows Job Object'i zorunlu ikinci savunma hattı olarak tanımlıyor; bunu geri almadan, Windows dışı platformlarda aynı yerde bir şey çağrılabilir olsun diye ince bir arayüz tanımlanıyor — üç platformu da şimdi implement etmek YAGNI'ye aykırı, ama arayüzü şimdi koymamak ileride `PluginLifecycleManager::activate()`'i yeniden yazmayı gerektirir.

Yeni modül: `src-tauri/src/resource_limits.rs` (diğer policy modülleri gibi `lib.rs`'e `mod resource_limits;` ile eklenir, `plugin_lifecycle`'ın kullandığı şekilde private kalır — `plugin-host` bu modülü asla görmez, karar mekanizması her zaman ana process'te).

```rust
/// architecture-notes.md 4.3/4.8 — extism'in epoch/memory limitine ek,
/// OS-seviyesi ikinci savunma hattı. `PluginLifecycleManager`'a inject
/// edilir (Arc<dyn ...>) ki testler platform-bağımlı davranış olmadan
/// bir no-op mock kullanabilsin.
pub trait ProcessResourceLimiter: Send + Sync {
    /// `command.spawn()`'dan ÖNCE çağrılır — çocuk süreç henüz yokken
    /// komuta bir şey iğnelemek gerektiğinde (örn. POSIX `pre_exec` hook'u
    /// ile `setrlimit`, ki fork sonrası/exec öncesi çocuğun içinde çalışmak
    /// zorunda). Varsayılan: no-op.
    fn configure(&self, _command: &mut tokio::process::Command) {}

    /// Başarılı bir spawn'dan HEMEN SONRA, canlı `child` ile çağrılır —
    /// Windows Job Object ataması bir açık process handle'a ihtiyaç duyar,
    /// bu da sadece spawn'dan sonra var olur, bu yüzden `configure`'da değil
    /// burada yapılır. Varsayılan: no-op.
    fn attach(&self, _child: &tokio::process::Child) -> std::io::Result<()> {
        Ok(())
    }
}

/// Host OS'a göre doğru concrete limiter'ı seçen TEK nokta — kod tabanında
/// bundan başka hiçbir yer `cfg!(windows)` ile limiter seçmemeli.
pub fn platform_resource_limiter() -> std::sync::Arc<dyn ProcessResourceLimiter> {
    #[cfg(windows)]
    { std::sync::Arc::new(windows_job_object::WindowsJobObjectLimiter::new()) }
    #[cfg(not(windows))]
    { std::sync::Arc::new(NoopResourceLimiter) }
}

struct NoopResourceLimiter;
impl ProcessResourceLimiter for NoopResourceLimiter {}
```

- **Windows (`windows_job_object.rs`, issue #26 — zaten planlı, şimdi implement edilmiyor):** `windows` crate ile `CreateJobObjectW` + `SetInformationJobObject` (`JOB_OBJECT_LIMIT_PROCESS_MEMORY`, CPU rate limiti, `JOB_OBJECT_LIMIT_ACTIVE_PROCESS=1`); `attach()` çocuğun `AsRawHandle` handle'ını `AssignProcessToJobObject`'e verir. `Cargo.toml`'a `[target.'cfg(windows)'.dependencies] windows = "..."` eklenmesi gerekir — bu, #26 implement edildiğinde yapılacak, bu PR'da eklenmiyor.
- **Linux/macOS (`NoopResourceLimiter`, şimdilik):** İkisi de `#[cfg(not(windows))]` altında aynı no-op'u paylaşır — hiçbir OS-seviyesi ikinci hat yok, sadece extism'in epoch/memory limiti (section 4.3'ün "birinci hat"ı) çalışıyor. Bu açıkça bir bilinen eksiklik olarak işaretlenir (README "Current status"a satır eklenir), sessizce "cross-platform kaynak izolasyonu var" iddia edilmez.
- **Gelecek adım (öncelik verildiğinde, ayrı issue'lar — şimdi implement edilmiyor):**
  1. **rlimit, Linux + macOS için ortak ilk gerçek implementasyon** — `setrlimit(RLIMIT_AS, RLIMIT_CPU, RLIMIT_NPROC)`, tokio'nun Unix'e özel `CommandExt::pre_exec` hook'u ile `configure()` içinde kurulur. İkisi de POSIX olduğu için aynı kod yolu, ayrı Linux/macOS struct'ına gerek yok — bu, cgroups'tan ya da sandbox-exec'ten önce yapılması gereken, maliyeti en düşük adım (root/özel yetki gerektirmiyor).
  2. **Linux cgroups v2** — çocuğun pid'ini kullanıcıya delege edilmiş bir cgroup slice'ının `memory.max`/`cpu.max`'ına yazmak; daha güçlü ama systemd-delegated cgroup erişimi (ya da root) gerektiriyor, masaüstü uygulamasının bunu varsayamayacağı bir altyapı ön şartı — bu yüzden rlimit'ten sonraki, isteğe bağlı güçlendirme.
  3. **macOS `sandbox-exec`/App Sandbox profili** — en güçlü ama en ağır seçenek, aynı nedenle rlimit'ten sonraya bırakılıyor.

**Çağrı noktası (tasarım, implement edilmiyor):** `PluginLifecycleManager` yeni bir `limiter: Arc<dyn ProcessResourceLimiter>` alanı alır (`new()` varsayılan olarak `platform_resource_limiter()` çağırır; testler no-op/mock inject edebilir — manifest/http client'ın zaten enjekte edildiği desene uyar). `activate()` içinde `command.spawn()`'dan önce `self.limiter.configure(&mut command)`, spawn başarılı olduktan sonra (stdin/stdout/stderr `take()` edilmeden önce) `self.limiter.attach(&child)` çağrılır.

**(d) Build ortamı — README notu nasıl genişletilir.** README'deki "Building on Windows" bölümü (Git-Bash-vs-PowerShell/`link.exe` çakışması, `vcvars64.bat`) **Windows'a özel bir tuzak** — diğer platformlarda "doğru shell'den çalıştır" türünden bir eşdeğeri yok, bu yüzden kapsamlı bir yeniden yazım değil, kısa bir netleştirme yeterli: "Building on macOS/Linux" başlığı altında (1) macOS için Xcode Command Line Tools (`xcode-select --install`) gerektiği, (2) Linux için dağıtıma göre WebKitGTK/libsoup/libayatana-appindicator geliştirme paketleri gerektiği, ikisinin de zaten linklenen [Tauri v2 prerequisites](https://v2.tauri.app/start/prerequisites/) sayfasında listelendiği, ve (3) bu iki platformda `cargo build`/`npm run tauri dev`'in herhangi bir POSIX shell'den sorunsuz çalıştığı (Windows'taki shell-seçimi tuzağının karşılığının olmadığı) belirtilir.

**Etkilenen modüller (implementasyon değil, kapsam notu):**
- Yeni modül: `src-tauri/src/resource_limits.rs` (trait + `platform_resource_limiter()` + `NoopResourceLimiter`), `lib.rs`'e `mod resource_limits;` eklenir.
- `PluginLifecycleManager` (`plugin_lifecycle.rs`): yeni `limiter` alanı, `activate()`'te iki yeni çağrı noktası (`configure`/`attach`) — ayrı bir issue.
- Windows Job Object implementasyonu (`windows_job_object.rs`, `Cargo.toml`'a `windows` crate) hâlâ issue #26'nın kapsamı, bu karar sadece onun oturacağı arayüzü tanımlıyor.
- `README.md`: "Building on Windows" başlığının yanına kısa bir "Building on macOS/Linux" notu.
- Henüz açılmamış, bu kararın gerektirdiği takip issue'ları: rlimit tabanlı Unix limiter, Linux cgroups v2 güçlendirmesi, macOS sandbox-exec güçlendirmesi — hepsi `area:security`/`area:cross-platform` etiketiyle, Windows Job Object (#26) tamamlandıktan sonra önceliklendirilecek.

---

## 5. Plugin Publish & Security Gate (CI/CD)

**Problem tanımı:** Section 4, bir plugin'in *çalışma zamanında* teknik olarak izole edilmesini çözüyor — ama "bu plugin'in kodu/manifest'i baştan kötü niyetli ya da tutarsız mı" sorusuna hiç dokunmuyor. Bu boşluk, plugin marketplace'e girmeden önce bir **CI/CD gate** ile kapatılıyor: plugin yazarının kendi reposunda zorunlu bir workflow adımı, registry'nin publish'i kabul etmesinin ön şartı olacak.

### 5.1 Karar ve Ana Trade-off
**Karar: Kabul edildi — ama CI step'in kendisi tek başına yeterli değil, registry-side kriptografik doğrulama (bkz. 5.2) olmadan bu gate kozmetik kalır.** CI step'i plugin yazarının kendi makinesinde/CI'ında çalıştığı için, "geçti" bilgisini biz doğrudan gözlemleyemiyoruz — bu yüzden kararı ikiye ayırıyoruz: (a) kontrolleri çalıştıran CI step'i (bizim sağladığımız bir GitHub Action) ve (b) bu step'in sonucunu registry'nin sahtecilik yapılamaz şekilde doğrulaması (attestation). (a) olmadan (b) imkansız, (b) olmadan (a) sadece iyi niyetli yazarlar için bir self-check'tir — kötü niyetli yazarı durdurmaz, çünkü workflow'u atlayıp paketi direkt bize upload edebilir.

**Ana trade-off:** Taramayı merkezi olarak bizim altyapımızda yapmak (sandboxed execution farm, daha güvenilir çünkü kontrol bizde) vs. kontrolü plugin yazarının CI'ına devredip sonucu kriptografik olarak doğrulamak (bizim için altyapı maliyeti yok, ama yazarın CI'ında donanım/zaman sınırlı olduğundan ağır analizler — fuzzing, derin statik analiz — pratikte yapılmayabilir, ve kontrolün *doğru* çalıştığına dair güvenimiz "attestation'ın kriptografik geçerliliği" ile sınırlıdır, "kontrolün içeriği doğru mu" ile değil). Bu proje "en küçük mimari" prensibini takip ettiği için devredilen model seçildi — merkezi bir execution farm kurmak şu an kapsam dışı. Kabul edilen sonuç: attestation sadece "deklare edilen kontroller bu tam pakette geçti" garantisi verir, "kod zararsızdır" garantisi vermez. Nihai güvenlik hâlâ Section 4'teki runtime sandbox'a ve kullanıcının kurulumda gördüğü izin listesine dayanır — bu gate, defense-in-depth'in bir katmanı, onun yerine geçmez.

### 5.2 Sahtecilik Yapılamaz Attestation (Kritik Açığın Çözümü)
**Problem:** Kötü niyetli bir yazar workflow'u hiç çalıştırmadan, ya da çalıştırıp farklı bir paketi registry'ye direkt upload ederek gate'i atlayabilir. **Çözüm:** GitHub Actions OIDC id-token exchange + backend tarafında imzalanan, paketin tam sha256 hash'ine bağlı kısa ömürlü bir attestation. (Bu, npm "provenance" ve PyPI "trusted publishing"in temelindeki Sigstore/SLSA keyless-signing deseniyle aynı — kendi kriptografik şemamızı icat etmiyoruz.)

**Akış:**
1. Plugin yazarı reposuna bizim sağladığımız reusable workflow'u ekler: `argoptic/plugin-gate-action@v1`, `.github/workflows/plugin-gate.yml` içinde, tag push'ta (`refs/tags/v*`) tetiklenecek şekilde.
2. Workflow, Section 5.3'teki kontrolleri çalıştırır. Herhangi biri fail ederse workflow durur, attestation hiç talep edilmez.
3. Tüm kontroller geçerse, final paketin (manifest.json + module.wasm + ui/ + assets/, deterministic/sorted-path tar) sha256'sı hesaplanır → `package_hash`.
4. Workflow, `permissions: id-token: write` ile GitHub'dan audience=`https://registry.argoptic.dev` olan kısa ömürlü bir OIDC JWT alır (`core.getIDToken()`).
5. Workflow bu JWT + `package_hash`'i registry'nin `POST /v1/attestations` endpoint'ine gönderir:
   ```json
   { "package_hash": "sha256:...", "plugin_id": "com.example.pod-metrics", "version": "1.2.0", "oidc_token": "<GitHub-signed JWT>" }
   ```
6. Backend, JWT imzasını GitHub'ın public JWKS'ine (`https://token.actions.githubusercontent.com/.well-known/jwks`) karşı doğrular; claim kontrolleri yapar: `repository` → plugin_id için kayıtlı ("claim" edilmiş) repo ile eşleşmeli; `job_workflow_ref` → bizim zorunlu workflow path'imizle eşleşmeli (`owner/repo/.github/workflows/plugin-gate.yml@refs/tags/*`); `ref` bir tag olmalı (mutasyona açık branch'lerden attestation alınmaz).
7. Doğrulama geçerse backend kendi Ed25519 anahtarıyla imzalı bir attestation üretir ve döner:
   ```json
   { "plugin_id": "com.example.pod-metrics", "version": "1.2.0", "package_hash": "sha256:...",
     "issued_at": "...", "expires_at": "<issued_at + 15m>", "signature": "<ed25519 sig>" }
   ```
8. Workflow, publish API çağrısına (paket upload, `POST /v1/plugins/:id/versions`) bu attestation'ı ekler.
9. Registry, upload anındaki gerçek paket baytlarının sha256'sını yeniden hesaplar ve **tam eşleşme** ister; attestation imzasını kendi public key'iyle doğrular; `expires_at` kontrolü yapar; `plugin_id`/`version` alanlarının istekle eşleştiğini kontrol eder. Herhangi biri tutmazsa publish **reddedilir**.
10. Attestation tek kullanımlıktır — `(plugin_id, version, package_hash)` üçlüsü registry'de "used" işaretlenir, replay/tekrar yükleme engellenir.

**Repo-plugin_id bağı (hijack önleme):** `plugin_id`'nin ilk publish'inde ("claim") yazarın beyan ettiği GitHub repo registry'de kalıcı olarak kaydedilir. Sonraki her attestation isteğinde OIDC token'ın `repository` claim'i bu kayıtla eşleşmek zorunda. Repo değişikliği (yazar repo taşırsa) otomatik güncellenmez — manuel, insan onaylı bir "transfer" akışı gerektirir; aksi halde farklı bir repo aynı `plugin_id` için sahte attestation üretebilirdi.

### 5.3 CI Step Kontrol Listesi: Otomatik vs. İnsan Gerektiren
`security.md`'deki 5 kategoriye göre ayrım:

1. **Permission bypass**
   - *Otomatik:* `wasm-tools`/`wasmparser` ile `module.wasm`'ın import section'ı statik çıkarılır; her import'un manifest `permissions.host_functions` listesinde olduğu doğrulanır (allowlist dışı import = hard fail). `allowed_hosts`/filesystem path'lerinde wildcard (`*`) veya path traversal (`..`) reddedilir.
   - *İnsan gerektirir:* deklare edilen izinlerin plugin'in iddia ettiği işlevle tutarlı/mantıklı olup olmadığı (örn. bir "renk seçici" plugin'inin network+filesystem istemesi) — bu bir review-flag'i, hard-fail değil.

2. **Resource escape**
   - *Otomatik:* paket boyutu limitleri (örn. wasm ≤ 20 MB, ui bundle ≤ 10 MB), manifest'te aşırı/tanımsız sayısal alan yok.
   - *İnsan/runtime gerektirir:* CPU/memory/sonsuz-döngü davranışı statik olarak güvenilir tespit edilemez — bunun gerçek savunma hattı zaten Section 4.3'teki Job Object + epoch + IPC watchdog; CI bunu garanti edemez, sadece hijyen kontrolü yapar.

3. **Cross-plugin leakage**
   - *Otomatik:* yok — bu kategori zaten plugin kodunun "iyi davranmasına" bağlı değil; `storage_scope` ve process izolasyonu host tarafında zorlanıyor (Section 4.6). CI'da ek kontrol anlamsız/redundant.

4. **iframe escape**
   - *Otomatik:* `ui/` bundle'ında statik tarama — inline `<script>` etiketleri, `eval(`, `new Function(`, `document.write` ile script injection pattern'leri hard-fail; `'self'` dışı origin'e sabit-string fetch/XHR/WebSocket çağrıları soft-flag (dinamik string ile atlatılabileceği için güvenilmez).
   - *İnsan gerektirir:* obfuscate/minified kod içindeki gizli bypass girişimleri statik taramayla güvenilir yakalanamaz — gerçek backstop zaten axum'un sıkı CSP header'ı (Section 4.4); CI sadece erken filtre.

5. **Supply-chain / manifest trust**
   - *Otomatik:* manifest JSON Schema doğrulaması (zorunlu alanlar, semver format, `entry` path'lerinin paket kökü dışına (`../`) çıkmaması), pakette symlink yasak, kaynak kod sağlanmışsa bağımlılık güvenlik taraması (`cargo audit`/`npm audit`).
   - *İnsan gerektirir:* wasm modülünün çalışma-zamanı *niyetinin* tespiti (mantık bombası, izin dahilinde kalan ama kötüye kullanılan `host_fetch` ile veri sızdırma) — CI bunu yapamaz, kabul edilen risk; gerçek savunma Section 4'teki runtime sandbox + kullanıcıya kurulumda gösterilen izin listesi.

**Sınır (açıkça not edilmeli):** Bu gate bir "kötü niyet dedektörü" değildir — manifest/kod *tutarlılığı* ve hijyen kontrolüdür. Deklare ettiği izinler dahilinde kötü niyetli davranan bir plugin'i yakalamaz; o risk zaten runtime izolasyon + kullanıcı onayıyla yönetiliyor.

### 5.4 Etkilenen Modüller (Implementasyon Değil, Kapsam Notu)
- Yeni backend endpoint: `POST /v1/attestations` (OIDC doğrulama + Ed25519 imzalama).
- Publish endpoint'i (`POST /v1/plugins/:id/versions`) attestation doğrulama adımı ile genişler (hash eşleşmesi + imza + expiry + tek-kullanım).
- Plugin registration akışına `source_repo` claim alanı eklenir (registry metadata'sında saklanır, transfer akışı insan onaylı).
- Reusable GitHub Action (`argoptic/plugin-gate-action`) ayrı bir repo olarak dağıtılır; Section 5.3 kontrolleri + Section 5.2 OIDC/attestation akışını implemente eder.
