# Flik ölçüm raporu

## %1–3 CPU ve 50 MB altı RAM hedefi

Güncel sürüm pencereyi `egui-winit` ile yönetiyor ve `softbuffer` üzerinden doğrudan ekran tamponuna çiziyor. Aşağıdaki ölçümler önceki OpenGL sürümüne ait. Yeni sürümün CPU ve RSS değerleri henüz ölçülmedi.

Her 32 × 32 piksellik bölge için çizim sırasını, konumları, renkleri ve doku koordinatlarını içeren bir özet tutulur. Yazı atlasına eklenen gliflerin etkilediği bölgeler de yeniden çizilir. Görüntü değişmediyse piksel çizimi atlanır. Pencerenin ilk çizimi, boyut değişikliği ve içeriği bilinmeyen bir tampona yeni kare yazılması tam çizim gerektirir. Çift tampon kullanıldığında son gönderimde değişen bölgeler de eski tampona işlenir.

Fare hareketi, kaydırma ve boyutlandırma sırasında gelen çizim istekleri birleştirilir. Bir kare tamamlandıktan sonra çizim maliyetine bağlı olarak 33–100 ms beklenir. Tıklamalar ve ilk tuş olayları hemen işlenir. Girdi yokken üst üste aynı görüntüyü üreten otomatik yenilemelerin arası kademeli olarak 480 ms’ye kadar açılır. Yeni veri ve kullanıcı girdisi bu ek süreyi beklemez. Veri toplama aralığı aynıdır.

Wayland üzerinde içerik ve boyut değişmeden pencere sisteminden gelen ek çizim istekleri arayüz hazırlanmadan elenir. X11 üzerinde pencere yeniden görünür olduğunda eldeki görüntü tekrar gönderilebilir. Arayüzün hazırladığı görüntü öncekiyle aynıysa ekran tamponu alınmaz. Piksel ızgarasına oturan yazılar doğrudan yazı tipi dokusundan okunur. İşlemci kullanımı özellikle ekran boyutu, süreç sayısı, yenileme aralığı ve etkileşim yoğunluğuna bağlıdır.

Wayland'de iki çizim tamponunun piksel verisi fiziksel genişlik × yükseklik × 8 bayt tutuyor. 1120 × 700 pikselde bu tutar 6,27 MB. 3840 × 2160 pikselde yalnızca tamponlar 66,36 MB tuttuğundan 50 MB tüm pencere boyutlarında garanti edilemiyor. Pencere gizlendiğinde ya da piksel sayısı önceki en yüksek değerin yarısının altına düştüğünde uygulama eski tamponları bırakıyor.

## Önceki OpenGL sürümü

19 Aralık 2026 · CachyOS Linux 7.3.9-2 · Ryzen 7 9800X3D (8 çekirdek, 16 iş parçacığı) · GeForce RTX 5080 · NVIDIA 620.85.02 · Rust 1.100.1, release profili

## Flik ve btop 1.4.8

Her uygulamayı 1 saniye yenileme aralığıyla ayrı ayrı çalıştırdım. Flik'te varsayılan Overview (1120 × 700), btop'ta CPU, bellek, ağ, süreçler ve GPU panelleri (Alacritty 0.17.0, 144 × 44 hücre) açıktı. İkisi de 1280 × 800 Xvfb ekranında Mesa llvmpipe ile çizildi. Yazılımsal çizim CPU ve bellek maliyetlerini etkiliyor. Donanım hızlandırmalı Wayland oturumunda sonuçlar değişebilir.

Her koşul üç kez ve farklı sıralarda çalıştı. Uygulamalara 5 saniye ısınma süresi verdim. Her tur 20 saniye sürdü. CPU hesabı işlem başına `/proc/PID/stat` kullanıcı ve çekirdek zamanı farkına dayanıyor. %100 bir mantıksal CPU'ya karşılık geliyor. RAM sütunu `smaps_rollup` üzerinden saniyede bir alınan 21 RSS değerinin ortalaması. Tabloda üç turun ortanca değerleri var. Xvfb süreci CPU ve RSS hesaplarına dahil değil.

| Koşul | CPU | RSS | Paket enerjisi (20 sn) | Paket gücü |
| --- | ---: | ---: | ---: | ---: |
| İki uygulama da kapalı | — | — | 1.101,5 J | 55,08 W |
| Flik | %2,40 | 120,66 MiB | 1.096,9 J | 54,84 W |
| btop süreci | %0,65 | 34,31 MiB | — | — |
| Alacritty süreci | %3,45 | 133,75 MiB | — | — |
| btop ve Alacritty toplamı | %4,10 | 168,07 MiB | 1.138,3 J | 56,91 W |

btop süreci tek başına daha az CPU ve RAM kullandı. Bu ortamda ayrı bir Alacritty penceresiyle toplam maliyeti Flik'i geçti. RSS toplandığında paylaşılan sayfalar iki kez sayılabilir. Zaten açık bir terminalin ek maliyeti farklıdır.

Enerji kaynağı RAPL `package-0/energy_uj` sayacıydı. Bu sayaç arka plan işleri dahil tüm CPU paketini kapsıyor. GPU veya prizden çekilen toplam enerji ölçülmedi. Paket gücü uygulamalar kapalıyken 54,53–57,18 W, Flik açıkken 49,72–55,63 W, btop ve Alacritty açıkken 55,95–57,29 W aralığındaydı. Bu kısa koşulardan uygulama başına net enerji veya tasarruf çıkarılamaz.

Üçlü karşılaştırma VRAM düzeltmesinden önce yapıldı. Düzeltmeden sonra Flik'i aynı koşullarda bir tur daha ölçtüm. CPU %2,45, RSS 120,59 MiB, paket enerjisi 1.207,0 J ve paket gücü 60,34 W çıktı. Bu ek koşu üstteki ortancalara dahil değil.

## Açılış ve örnekleme süresi

10 saniye yenileme ayarıyla iki çalıştırmada ilk veri 18,89 ve 23,57 ms sonra teslim edildi. İlk turda CPU kimliği, RAM ve diğer anlık değerler hazır. İki okuma gerektiren yüzdeler ve hızlar bu turda boş kalıyor. 250 ms sonra başlatılan ikinci tur 268,84 ve 269,68 ms'de teslim edildi. Ardından ayarlanan yenileme aralığı uygulanıyor. Süreler örnekleyicinin başlatılmasından itibaren ölçüldü. Pencere oluşturma ve çizim dahil değil.

| Ölçüm | Örnek | Ortanca | p95 | En uzun |
| --- | ---: | ---: | ---: | ---: |
| Flik, tur başlangıcından tüketiciye teslim | 30 | 18,59 ms | 19,49 ms | 19,53 ms |
| Flik, ardışık tur başlangıçları arası | 30 | 1.000,058 ms | 1.000,062 ms | 1.000,063 ms |
| btop, veri toplama | 23 | 25,05 ms | 25,45 ms | 25,54 ms |

Flik'in ilk iki turunu dışarıda bıraktım. Kalan turlarda 550–554 süreç vardı. Ölçüm, geçmişe kaydetme ve bildirimin ardından örneği alma süresini de kapsıyor. btop'un ayrı bir terminaldeki `--debug` çıktısından ilk tur hariç `total / collect` sütununu aldım. Kapsamlar farklı olduğu için bu sayılardan bir hızlanma oranı çıkarmadım.

## Sistem araçlarıyla karşılaştırma

Aşağıdaki değerler VRAM düzeltmesinden sonraki koşudan. Birer saniyelik 10 aralık ve 11 anlık okuma kullandım. Flik ve referans araçlarının okuma anları birkaç milisaniye farklı olabiliyor. Son sütun her eşleşmedeki mutlak farkların ortalaması.

| Ölçüm | Araç | Flik ortalaması | Referans ortalaması | Ortalama mutlak fark |
| --- | --- | ---: | ---: | ---: |
| CPU, boşta ve G/Ç bekleme hariç | `mpstat` | %6,70 | %6,69 | 0,13 yüzde puanı |
| Kullanılan RAM | `free -b` | 16.010,59 MiB | 16.005,36 MiB | 6,01 MiB |
| nvme1n1 okuma | `iostat -dk` | 13.056,04 KiB/sn | 13.056,80 KiB/sn | 0,76 KiB/sn |
| nvme1n1 yazma | `iostat -dk` | 8.901,88 KiB/sn | 8.902,40 KiB/sn | 0,52 KiB/sn |
| eno1 indirme | `ip -s link` | 5.494,8 B/sn | 5.496,8 B/sn | 5,4 B/sn |
| eno1 yükleme | `ip -s link` | 2.733,5 B/sn | 2.735,7 B/sn | 3,0 B/sn |
| lo, her iki yönde | `ip -s link` | 1.050.538,5 B/sn | 1.050.740,8 B/sn | 908,5 B/sn |
| GPU kullanımı | `nvidia-smi` | %15,55 | %15,55 | 0 yüzde puanı |
| Kullanılan VRAM | `nvidia-smi` | 5.725,72 MiB | 5.726,00 MiB | 0,28 MiB |
| GPU sıcaklığı | `nvidia-smi` | 49,09 °C | 48,96 °C | 0,20 °C |
| GPU gücü | `nvidia-smi` | 67,117 W | 67,116 W | 0,003 W |

Her aralıkta geçici bir dosyaya doğrudan 8 MiB yazıp okudum ve yerel döngüye 1 MiB UDP yükü gönderdim. Ağ hızları için `ip` sayaç farklarını nominal 1 saniyeye böldüm. Flik kendi gerçek okuma aralığını kullanıyor. `eno1` ve `lo` birikimli sayaçları tüm eşleşmelerde aynıydı. Toplam RAM ve VRAM, dört diskin `lsblk -bd` boyutları ve kök dosya sisteminin `df -B1 /` kapasitesi de birebir eşleşti.

İlk koşuda Flik kullanılan VRAM'i ortalama 423,12 MiB fazla gösterdi. [NVIDIA'nın NVML başlık dosyasına](https://raw.githubusercontent.com/NVIDIA/go-nvml/main/pkg/nvml/nvml.h) göre eski bellek çağrısı sürücünün ayırdığı alanı da kullanıma ekliyor. Yeni sürüm `nvmlDeviceGetMemoryInfo_v2` ile ayrılmış alanı hariç tutuyor. v2 kullanılamadığında eski çağrıya dönülüyor ve bu fark tekrar görülebilir.

## GPU güç yönetimi

Gerçek sistemde iki ekran bağlı tek NVIDIA kartı vardı. Kart etkin kaldı, `runtime_suspended_time` sıfırdı. **Fiziksel hibrit dizüstünde uyanma ve yeniden uykuya geçiş doğrulanamadı.**

Bubblewrap ile yalıtılmış bir sysfs görünümünde etkin i915 kartının yanına AMD, NVIDIA, Xe ve farklı sensör isimli ikinci bir i915 ekledim. Yedi durumu ikişer tur çalıştırdım. Uyku, uykuya giriş, uyanma, hata, desteklenmeyen çalışma zamanı güç yönetimiyle D3hot, durum dosyası olmadan D3cold ve her iki dosyanın eksikliği kapsandı. `inotify` yalnız etkin kartın fan ve güç dosyalarının açıldığını gösterdi. Diğer kartların izlenen sensörleri, AMD yük ve VRAM dosyaları ile NVML kütüphanesi açılmadı. Bu kontrol sürücünün kendi davranışını veya son durum okumasıyla cihaz erişimi arasındaki olası geçişi kapsamıyor.

## Süreç işlemleri

- Yalnız doğrulama için açılan `sleep` süreçlerinde durdurma, sürdürme, sonlandırma ve zorla kapatma başarılı oldu. Başlangıç zamanı veya procfs inode'u değişmiş kimlikler, zombi süreçler ve tamamen kapanmış süreçler için `NotFound` döndü.
- Geçici kullanıcı ve PID ad alanında PID 3'ü ikinci bir sürece yeniden verdim. Önceki seçim reddedildi. Eski dizin tanıtıcısıyla doğrudan sinyal gönderimi de `ESRCH` döndürdü ve yeni süreç çalışmayı sürdürdü.
- Yalıtılmış bir kullanıcı servisinde `pidfd_send_signal` çağrısını `EPERM` ile reddettim. Flik `PermissionDenied` döndürdü. Süreç durmadı ve sayısal PID ile yeniden deneme yapılmadı.

## Tekrarlama

Aşağıdaki komutlar depodaki üç kontrolü çalıştırır. CPU, RSS ve paket enerjisi karşılaştırmasında Intel RAPL, Xvfb, Alacritty, btop ve etkin bir GPU kullanıldı. Hibrit sistemde uyku davranışını incelerken btop ve `nvidia-smi` gibi ek sorgu yapan araçları kapalı tutun.

```sh
cargo build --release --locked
cargo test --release --locked -- --include-ignored --test-threads=1 --nocapture
```

Sistem araçlarıyla eşzamanlı karşılaştırma, PID ad alanı, yetki reddi ve çoklu kart benzetimi ayrıca çalıştırıldı. Bu komutlar o deneyleri otomatik olarak tekrarlamaz.
