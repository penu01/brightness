# DimKit

DimKit, Windows 10 ve 11 (x64) için bir ekran parlaklığı ve kontrast denetleyicisidir. Saat yanındaki güneş simgesine tıklayarak ekran denetimlerini açabilirsiniz.

[Kurulum dosyasını indir](https://github.com/penu01/brightness/releases/latest/download/DimKit-Setup.exe) · [ZIP paketini indir](https://github.com/penu01/brightness/releases/latest/download/DimKit.zip) · [Sürüm notları](https://github.com/penu01/brightness/releases)

## Özellikler
- **Sistem tepsisi paneli.** Saatin yanından açılır ve dışarı tıklayınca gizlenir.
- **Donanım Desteği (WMI + DDC/CI):**
  - Dahili laptop ekranları için doğrudan Win32 COM `WmiMonitorBrightnessMethods` (sıfır alt süreç, anlık tepki).
  - Harici oyuncu monitörleri (ASUS TUF GAMING VG249QM5A vb.) için dayanıklı DDC/CI **Parlaklık (VCP `0x10`)** ve **Kontrast (VCP `0x12`)** kontrolü — hız sınırlama (`45 ms`), istek birleştirme, yeniden deneme ve uyku/uyanma sonrası otomatik tutamaç yenileme ile.
  - Gerçek EDID monitör isimleri (`QueryDisplayConfig`).
- **Ekran başına sınırlar.** Parlaklık ve varsa kontrast için ayrı alt ve üst sınırlar ayarlayabilirsiniz.
- **Senkronize / Bağımsız Mod:** Tek kaydırıcıdan tüm ekranları birlikte veya ayrı ayrı yönetme.
- **Sürüklemeyi Bırakınca Uygula:** İsteğe bağlı olarak parlaklık ve kontrast değerlerini yalnızca fareyi bıraktığınızda tek seferde gönderme.
- **Yazılımsal karartma ve artırma.** Donanım parlaklık kontrolü kullanılamadığında gamma ile görüntü karartılabilir. Deneysel yazılımsal artırma orta tonları aydınlatır.
- **Windows ile Otomatik Başlatma & Tek-Örnek Koruması.**

## Kurulum
Mevcut DimKit kurulumunu güncellemeden önce sistem tepsisinden **Çıkış**'ı seçin ve yeni kurulum dosyasını çalıştırın. DimKit'ten önceki uygulama ayrı kurulmuşsa önce onu kapatın ve otomatik başlatmasını devre dışı bırakın.

1. `DimKit-Setup.exe` dosyasını çalıştırın. Çevrimdışı kurulum paketi gerekli DLL’leri içerir.
2. DimKit, yönetici izni gerektirmeden `%LOCALAPPDATA%\DimKit` konumuna kurulur. Başlat Menüsü’ndeki **DimKit** klasörüne **DimKit** ve **DimKit Kaldır** kısayolları eklenir. Güncellemeden önce çalışan DimKit’i sistem tepsisinden kapatın.
3. **DimKit Kaldır** kısayolundan veya Windows **Ayarlar → Uygulamalar** bölümünden kaldırabilirsiniz. Setup’ın kaldırıcısı DimKit’in ayarlarını, gamma kayıtlarını, otomatik başlatma kaydını ve kısayollarını da siler.

ZIP ile kurmak için `DimKit.zip` dosyasının tamamını çıkarın ve içindeki `install.bat` dosyasını çalıştırın. Bu dağıtımın kaldırma betiği `uninstall.bat` dosyasıdır.

## Derleme
Proje kökündeki `build.bat` eski debug/release Cargo çıktılarını ve önceki dağıtım dosyalarını temizler, release'i oluşturur ve `dist\DimKit.zip` bağımsız x64 kurulum paketini hazırlar. İlk paketlemede `stage-angle.ps1` Direct3D 9 ve 11 kitaplıklarını MSYS2’den indirip SHA-256 ile doğrular. Sonraki derlemeler `target\angle` önbelleğini kullanır. Kurulum için ZIP’in tamamını çıkarın. Paket içindeki kullanıcı yönergeleri `PACKAGE_README.md` dosyasından oluşturulur.

Tek dosyalı kurulum için `build.bat` sonrasında PowerShell’den `powershell -NoProfile -ExecutionPolicy Bypass -File .\build-setup.ps1` çalıştırın. Betik `dist\DimKit-Setup.exe` dosyasını üretir. NSIS, PATH üzerinde bulunamazsa ilk çalıştırmada doğrulanmış derleyici `target\setup-tools` altına indirilir. Setup ve ZIP ayrı dağıtım dosyalarıdır.

## Grafik uyumluluğu

DimKit arayüzü sırasıyla OpenGL, Direct3D 12, Direct3D 11 ve Direct3D 9 ile başlatmayı dener. Belirli bir Direct3D sürümünü denemek için DimKit’i kapatıp `DimKit.exe --dx11`, `DimKit.exe --dx9` veya `DimKit.exe --dx12` komutunu çalıştırın. `--compat` seçeneği Direct3D 12’yi seçer. Direct3D 9 ve 11, paketle gelen ANGLE kitaplıklarını kullanır. Aşağıdaki komutlarla arayüzü açmadan ekranları listeleyebilir veya parlaklığı ayarlayabilirsiniz.

## Komut Satırı (CLI)
```powershell
DimKit.exe --list                # Monitörleri, parlaklık ve kontrastları listele
DimKit.exe --diagnose            # WMI & DDC/CI tanılama çıktısı
DimKit.exe --set 60              # Tüm ekranları %60 yap
DimKit.exe --set VG249QM5A 75    # Belirli monitörü %75 yap
DimKit.exe --minimized           # Sistem tepsisinde gizli başlat
```

`--set` komutunu kullanmadan önce DimKit'i sistem tepsisinden kapatın. Yazılım karartmada artırma kapalıyken `--set 100`, komut satırının uyguladığı eğri hâlâ etkinse önceki gamma eğrisini geri yükler.
