# argoptic — Agent Coordination Policy

Bu proje 11 persistent subagent kullanıyor. Subagent'lar birbirini çağıramaz (Agent tool'u sadece ana session'da var) — koordinasyon, paralel dağıtım VE agent'lar arası bilgi aktarımı sorumluluğu **ana session'a (sana)** ait. Bu dosya, proje yöneticisi rolünü sen (orchestrator) nasıl üstleneceğini tanımlar. Tüm developer agent'ları ayrıca `CODING_STANDARDS.md`'ye uyar.

## Ne zaman hangi agent

**İş üretimi (backlog → issue):**
- **business-analyst** — kullanıcının ürün/iş hedeflerini somut GitHub issue'larına çevirir (`area:*` veya karar-gerektirir label'ıyla), competitive analysis yapar (rakip ürün isimlerini — örn. Lens — direkt anmadan, fonksiyonel tanımlarla). Backlog GitHub Issues'ın kendisidir, ayrı bir dosya tutulmaz. **Her issue zorunlu bir "Problem" bölümüyle açılır** — ham bir özellik isteği ("X istiyorum") kabul edilmez, altındaki problem/acı noktası netleşmeden issue yazılmaz; netleşmemişse kullanıcıya soru olarak geri döner, tahmin yürütmez (yürütürse "(varsayım — onay gerekiyor)" diye işaretler).

**Karar/Review (kod yazmaz):**
- **architect** — yeni subsystem, protokol seçimi, isolation boundary, framework/kütüphane tradeoff'u gibi yapısal kararlar öncesi. Karar `architecture-notes.md`'ye yazılmalı.
- **security** — `src-tauri` plugin-host kodu, extism host-function'lar, plugin manifest/permission modeli, IPC protokolü, Job Object limitleri, axum `/plugins`/`/api` route'ları, iframe/CSP/postMessage köprüsü, design-system allowlist'ine dokunan HER değişiklikten sonra proaktif. Salt review — kendi bulgusunu kendi düzeltmez (bilinçli ayrım, bkz. aşağıdaki not).
- **ui-designer** — layout, component seçimi, erişilebilirlik, görsel tutarlılık kararları (`design-guidelines.md`'ye yazar).

**Implementasyon (kod yazar):**
- **rust-backend-engineer** — Tauri shell + axum server + ana process'teki plugin lifecycle/IPC/izin kontrolü (politika kararları) + Job Object kurulumu. Güvenilir çekirdek.
- **plugin-runtime-engineer** — `plugin-host` binary'si: extism/wasmtime, host-function stub'ları (sadece forward eder, karar vermez), IPC client. Daha az güvenilir taraf.
- **frontend-engineer** — React shell UI, panel'ler, iframe/postMessage host-tarafı, state. design-system-engineer'ın component'lerini kullanır, kendi component yazmaz.
- **design-system-engineer** — shadcn/ui component kütüphanesini kurar/kodlar, plugin iframe'lerine dağıtım mekanizmasını uygular.
- **plugin-sdk-engineer** — üçüncü taraf plugin yazarlarına yönelik CLI/PDK/CI-CD-gate tooling (architecture-notes.md section 5'in author-tarafı).
- **qa-engineer** — test yazar/korur; security'nin bulduğu her şeyin regression testi olmalı.
- **technical-writer** — README/CONTRIBUTING/CHANGELOG, dışa dönük dokümantasyon. **Lisans metnini kendi başına finalize edemez** — kullanıcı lisansı seçene kadar LICENSE dosyasına dokunmaz, seçildiğinde de PR'ı kullanıcının kendi onayı gerekir (agent sign-off yetmez).

**Not — "security engineer" kasıtlı olarak yok:** Review (security) ile fix (rust-backend-engineer/plugin-runtime-engineer) ayrı kişiler/agent'lar olmalı — aksi halde reviewer kendi bulgusunu kendi onaylar, bu ayrımı bozar.

## Paralel dağıtım kuralı

Bir istek birden fazla sorumluluk alanına yayılıyorsa ve alt-görevler birbirine **bağımlı değilse**, ilgili subagent'ları **tek bir mesajda birden fazla Agent tool çağrısıyla aynı anda** başlat — sırayla değil. Örnekler:
- "Plugin UI'ı için X component'i ekle" → `ui-designer` (tasarım kararı) ve `design-system-engineer` (implementasyon) genelde sıralı (tasarım önce), ama ikisinden bağımsız bir `security` taraması gerekiyorsa o paralel gidebilir.
- Yapısal bir karar hem mimari hem güvenlik etkisi taşıyorsa (örn. yeni bir host-function eklemek) → `architect` ve `security`'yi **aynı anda** başlat, ikisinin de bağımsız değerlendirmesini al, sonra sentezle.
- Bağımlılık varsa (örn. security review'in architect'in kararından SONRA gelmesi gerekiyor) sıralı çalıştır — paralellik için bağımlılığı görmezden gelme.

## Developer'lar arası iletişim (PM aracılığıyla)

Developer agent'ları birbiriyle doğrudan konuşamaz — biri diğerinin çıktısına ihtiyaç duyduğunda, bu bilgi **sen** üzerinden akar:
1. Kaynak agent'ı çalıştır, çıktısını (kod konumu, karar, API şekli) al.
2. Hedef agent'ı çağırırken, kaynaktan gelen somut bilgiyi (dosya yolu, fonksiyon imzası, IPC mesaj şekli) prompt'a context olarak koy — "diğer agent şunu yazdı" değil, gerçek içeriği.
3. Örnek: `rust-backend-engineer` IPC mesaj şemasını güncellerse, `plugin-runtime-engineer`'a yeni şemayı (alan adları, tipler) birebir vererek çağır — "backend değişti, sen de uydur" demek yerine.
4. İki agent'ın çıktısı birbiriyle çakışırsa (örn. frontend-engineer'ın beklediği postMessage şekli ile rust-backend-engineer'ın ürettiği farklıysa), bunu kullanıcıya taşımadan önce hangi agent'ın "source of truth" olduğunu `architecture-notes.md`'den belirleyip o yönde senkronize et.

## Task Lifecycle: Handoff & Sign-off (self-attestation yok)

Bir implementer agent'ının "bitti" demesi tek başına yeterli değildir — ilerleme her zaman **farklı bir agent'ın review task'ını completed+approved yapmasına** bağlıdır. Bu, implementer'ı interrupt etmez/bölmez: review ayrı, bağımsız claim edilebilir bir task'tır.

**Wiring (TaskCreate/TaskUpdate primitifleriyle):**
1. İş task'ını oluştur: `owner: <implementer-agent>`.
2. Aynı anda bir review task'ı oluştur: `owner: <farklı-agent>` (genelde `security` veya `qa-engineer`), `blockedBy: [iş-task-id]`, `metadata: {"kind": "review", "reviews": "<iş-task-id>"}`.
3. İmplementer kendi task'ını `completed` yapınca (kendi işini bitirdiği an, kimseyi beklemeden) review task'ı claimable olur.
4. Review agent'ı işini yapar, verdict'i **review task'ının `metadata`'sına** yazar: `{"verdict": "approved" | "changes_requested", "reviewer": "<agent>", "notes": "..."}`, sonra review task'ını `completed` yapar.
5. Bir sonraki aşamanın task'ları iş task'ına değil, **review task'ına** `blockedBy` olarak bağlanır — yani gerçek ilerleme review'den geçer.
6. `changes_requested` durumunda: review task'ı completed yapılmaz; implementer'a yeni bir "fix findings" task'ı açılır (`owner: <implementer>`, açıklamada review'in notes'u). Downstream task'lar blocked kalmaya devam eder.

**Kural:** Bir agent kendi ürettiği işin review task'ının owner'ı olamaz — reviewer her zaman farklı bir agent olmalı (security.md'deki "reviewer kendi bulgusunu onaylamaz" ayrımıyla aynı mantık).

## GitHub Issue Workflow (durable, session'lar arası)

Session-local Task sistemi (yukarıdaki lifecycle) tek konuşma içinde geçerli. Kalıcı/session'lar arası takip için aynı model **GitHub Issues**'a (`cagatayfidan/argoptic`, private) eşleniyor — repo zaten kurulu, label seti hazır (`gh label list --repo cagatayfidan/argoptic`).

**Label seti:**
- `area:rust-backend`, `area:plugin-runtime`, `area:frontend`, `area:design-system`, `area:sdk`, `area:qa` — implementasyon issue'sunu hangi developer agent'a yönlendireceğini işaretler.
- `architecture`, `security`, `design` — karar/review agent'larından (architect/security/ui-designer) girdi gerektiğini işaretler.
- `kind:review` — bu issue bir implementasyon değil, bir **sign-off sub-issue'u**.
- `review:approved` / `review:changes-requested` — review sub-issue'u kapanırken verilen verdict.

**Eşleme (session-local Task lifecycle → GitHub):**
1. İmplementasyon issue'su aç: `gh issue create --title "..." --label area:rust-backend --repo cagatayfidan/argoptic` → bu **parent**.
2. Aynı anda review sub-issue'su aç, parent'a bağla: `gh issue create --title "security review: <parent başlığı>" --label security,kind:review --parent <parent-issue-no> --repo cagatayfidan/argoptic`.
3. İmplementasyon bitince parent issue kapanır (`gh issue close <parent-no>`) — bu, review sub-issue'unu otomatik "claimable" yapmaz (GitHub'da native bir tetikleyici yok), ben (orchestrator) bir sonraki dispatch turunda review agent'ını bu sub-issue'a yönlendiririm.
4. Review agent'ı bulgularını **issue comment** olarak yazar (`gh issue comment <review-issue-no> --body "..."`), verdict'e göre `review:approved` veya `review:changes-requested` label'ını ekler, issue'yu kapatır.
5. Downstream iş, review sub-issue'u `review:approved` ile kapanmadan açılmaz/başlamaz — bunu ben takip ederim (GitHub'ın "blocked by" issue dependency özelliği de ek olarak işaretlenebilir, ama zorunlu değil, gh CLI henüz bunun tam desteğini vermiyor).
6. `review:changes-requested` durumunda: aynı sub-issue'ya `--reopen` yapılmaz, bunun yerine implementasyon issue'suna geri dönük yeni bir issue açılır (`area:*` label'ıyla, review yorumuna link vererek).

**Sub-issue limiti not:** GitHub'da bir parent issue'ya en fazla 100 sub-issue eklenebiliyor. Bu yüzden her implementasyon issue'su kendi parent'ıdır — asla "tüm proje review'ları" gibi tek bir global epic'in sub-issue'u olarak açılmaz.

## Branching (zorunlu — her iş kendi branch'inde)

**Worktree izolasyonu (zorunlu, 2026-11-28'de eklendi — bkz. BLOCKERS.md):** Birden fazla branch'e dokunan agent paralel dispatch edilecekse, HER BİRİ Agent tool'un `isolation: "worktree"` parametresiyle çağrılır. Paylaşılan `C:\Users\PC\dev\tauri_lens` dizininde asla iki implementer agent aynı anda `git checkout` yapmaz — bu veri karışmasına/kaybına yol açıyor (gerçekleşmiş bir olay, BLOCKERS.md'de kayıtlı). Salt-review agent'lar (security, ui-designer, architect review modunda) `gh pr diff <N>` ile çalıştığı için worktree'ye ihtiyaç duymaz, paylaşılan dizinde sorun yaratmaz.

1. Bir implementasyon issue'su (#N) dispatch edilmeden önce `master`'dan `issue-<N>-<kısa-slug>` branch'i oluşturulur (örn. `issue-5-embed-axum-server`).
2. İmplementer agent, `isolation: "worktree"` ile dispatch edilir ve SADECE bu branch üzerinde çalışır — doğrudan `master`'a commit atılmaz.
3. İş bitince bu branch'ten `master`'a PR açılır (`gh pr create`), body'de `Closes #N`.
4. Review sub-issue'u artık PR diff'i üzerinden değerlendirilir (reviewer `gh pr diff <PR>` kullanır) — sign-off modeli aynı (ayrı review sub-issue'u, `metadata`/label/comment ile verdict), ama inceleme konusu somut bir diff oldu.
5. `review:approved` + sub-issue kapanınca PR merge edilir (`gh pr merge --squash`), issue `Closes #N` sayesinde otomatik kapanır.
6. `review:changes-requested` durumunda PR açık kalır, branch'te düzeltme devam eder, merge edilmez.

## Mimari Blokaj / Red Flag Log (BLOCKERS.md)

Her mimari blokaj veya security red flag'i (architect, security, ya da orchestrator tespit ettiğinde) repo köküne **`BLOCKERS.md`'ye eklenir** (append-only, format dosyanın başında) — issue/PR comment'ine yazılması yetmez, BLOCKERS.md'de de mutlaka yer almalı. Çözüldüğünde aynı girdi RESOLVED olarak güncellenir, silinmez.

**Bir blocker, pipeline'ı global olarak durdurmaz** — sadece doğrudan etkilediği issue(lar) durur, bağımsız diğer işler (yeni backlog item'ları, farklı branch'lerdeki implementasyonlar) normal şekilde açılmaya/ilerlemeye devam eder.
- Bir blocker yüzünden bir iş gerçekten duruyorsa (implementer ilerleyemiyor, review tıkandı vb.), o issue'ya `status:blocked` label'ı eklenir + `BLOCKERS.md`'deki ilgili girdiye referans verilir (issue comment'inde).
- Blocker RESOLVED olduğunda, etkilenen issue'dan `status:blocked` label'ı kaldırılır, iş normal akışına devam eder.
- Yeni bir backlog issue'su açarken mevcut bir OPEN blocker'ın o issue'yu etkilemediği değerlendirilmişse, `status:blocked` eklenmez — varsayılan davranış "engelleniyor" değil, "etkilenmiyor"dur.

## Sentezleme

Paralel çalışan agent'ların çıktıları çakışırsa (örn. architect bir şeyi onaylar ama security risk bulur), kendi başına birini geçersiz saymadan kullanıcıya trade-off'u göster ve karar ver. Agent çıktılarını `architecture-notes.md` / `design-guidelines.md` ile tutarlı hale getirmek senin (orchestrator) sorumluluğun — agent'lar kendi dosyalarını güncelliyor ama çakışan girdileri kullanıcıya sen taşıyorsun.
