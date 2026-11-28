# tauri_lens — Coding Standards

Tüm developer agent'ları (`rust-backend-engineer`, `plugin-runtime-engineer`, `frontend-engineer`, `plugin-sdk-engineer`, `design-system-engineer`) ve bu projede kod yazan herkes için standart prensipler. `architect` ve `security` bu prensiplere göre review yapar.

## 1. KISS (Keep It Simple, Stupid)
En basit çözüm, ihtiyacı karşılayan çözümdür. Daha "zarif"/genel bir çözüm, somut bir gereksinim karşılığı değilse tercih edilmez.

## 2. YAGNI (You Aren't Gonna Need It)
Şu an istenmeyen bir esnekliği/özelliği "ileride gerekir" diye şimdiden inşa etme. Gelecekteki varsayımsal gereksinimler için tasarlama — gerektiğinde eklenir.

## 3. Principle of Least Privilege
Her fonksiyon/modül/process sadece ihtiyacı olan veriye/yeteneğe erişsin. Bu projede zaten manifest/permission modelinin (`host_functions` allowlist, `allowed_hosts`, `storage_scope`) kalbi — ama genel kod yazarken de uygulanır: "belki gerekir" diye fazladan parametre, erişim, ya da geniş scope verilmez.

## 4. Secure/Fail-safe Defaults
İzinler ve davranışlar varsayılan olarak **kapalı/kısıtlı** olmalı (örn. manifest'te `filesystem: []`). Bir şey eksik veya belirsizse sistem "reddet" yönünde hata vermeli, "izin ver" yönünde değil. plugin-host crash ettiğinde varsayılan davranış "unhealthy" işaretlemek, sessizce devam etmek değil.

## 5. Defense in Depth
Hiçbir tek kontrol noktasına güvenme. Her güvenlik kararı en az 2 bağımsız katmanda doğrulanmalı (örn. Wasm sandbox + process isolation + Job Object + CSP + IPC watchdog — `architecture-notes.md` section 4). Bir katman atlanırsa/bypass edilirse bile bir sonraki katman yakalamalı.

## 6. Separation of Concerns — Mekanizma vs Politika
"Bunu yapma yetkisi var mı" kontrolü (politika) ile "bunu nasıl yap" (mekanizma) hiçbir zaman aynı fonksiyonda/process'te karışmasın. `plugin-runtime-engineer`'ın sahip olduğu plugin-host sadece *forward eder*; `rust-backend-engineer`'ın sahip olduğu ana process *karar verir*. Bu ayrım agent sınırlarının kendisi, kod seviyesinde de bozulmamalı.

## 7. Explicit over Implicit
Özellikle IPC/manifest/host-function sözleşmelerinde: hiçbir alan "varsayılan davranış" ile zımni çıkarılmasın, her izin/capability manifest'te açıkça yazılı olsun. Üçüncü taraf plugin yazarları bu kodu okuyacak — implicit davranış onlar için de belirsizlik/hata kaynağı.

## 8. Crash-only Software / Let It Crash, Recover Deterministically
Hata durumunu "önlemeye" çalışıp karmaşık recovery kodu yazmak yerine, temiz çökme + deterministik yeniden başlatmayı tercih et. plugin-host zaten bu modelle tasarlandı (çöker, ana process bekliyor, temiz respawn eder — 4.3'teki watchdog).

## 9. Parse, Don't Validate
Dış veriyi (manifest, IPC mesajı) bir kere type-safe bir struct'a parse et, sonra kod tabanının her yerinde o struct'ın var olması = zaten geçerli olduğunu garanti etsin. Dağınık `if is_valid(...)` kontrolleri yerine, geçersiz durumu type sisteminde temsil edilemez hale getir (örn. `AllowedHosts(Vec<Host>)` gibi).

## 10. Rule of Three (DRY'ın disiplinli hali)
DRY'ı kontrolsüz uygulamak YAGNI/KISS'in tersine düşer. İki benzer kod bloğu abstraction'a değmez — üçüncü tekrar gelince çıkar.
