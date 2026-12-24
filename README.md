# DimKit

Rust ile yazılmış, hafif ve kararlı Windows 10/11 parlaklık ve kontrast kontrol uygulaması.

## Özellikler
- **Windows 11 Hızlı Ayarlar Tarzı Panel:** Çerçevesiz, görev çubuğunda yer kaplamayan, saat / sistem tepsisinin hemen üstünde açılan ve dışarı tıklayınca otomatik gizlenen panel.
- **Donanım Desteği (WMI + DDC/CI):**
  - Dahili laptop ekranları için doğrudan Win32 COM `WmiMonitorBrightnessMethods` (sıfır alt süreç, anlık tepki).
  - Harici oyuncu monitörleri (ASUS TUF GAMING VG249QM5A vb.) için dayanıklı DDC/CI **Parlaklık (VCP `0x10`)** ve **Kontrast (VCP `0x12`)** kontrolü — hız sınırlama (`45 ms`), istek birleştirme, yeniden deneme ve uyku/uyanma sonrası otomatik tutamaç yenileme ile.
  - Gerçek EDID monitör isimleri (`QueryDisplayConfig`).
- **Ekran Bazlı Parlaklık Sınırları (`Min–Max %`):** Her ekran için ayrı alt ve üst sınır (örn. `5%–80%`).
- **Senkronize / Bağımsız Mod:** Tek kaydırıcıdan tüm ekranları birlikte veya ayrı ayrı yönetme.
- **Sürüklemeyi Bırakınca Uygula:** İsteğe bağlı olarak parlaklık ve kontrast değerlerini yalnızca fareyi bıraktığınızda tek seferde gönderme.
- **Yazılım Karartma Yedeği:** ELMB gibi donanım parlaklığını kilitleyen modlar açıkken `SetDeviceGammaRamp` ile karartma.
- **Windows ile Otomatik Başlatma & Tek-Örnek Koruması.**

## Kurulum
**Önceki sürümden geçiş:** Önceki sürümü tamamen kapatın ve otomatik başlatmasını devre dışı bırakın. Ayarlar otomatik olarak taşınmaz; önceki sürüm ve DimKit aynı anda ekranları denetlememelidir.

1. Gönderilen `DimKit.zip` paketini bir klasöre çıkarıp içindeki `install.bat` dosyasını çalıştırın. Kaynak projeden kurulum için proje kökündeki `install.bat` dosyasını kullanın.
2. Uygulama `%LOCALAPPDATA%\DimKit\DimKit.exe` konumuna kurulur, Başlat Menüsü kısayolu oluşturulur ve sistem tepsisinde çalışır.
3. Kaldırmak için kurulum paketindeki `uninstall.bat` dosyasını çalıştırın.

## Derleme
Proje kökündeki `build.bat` eski debug/release Cargo çıktılarını ve önceki dağıtım dosyalarını temizler, release'i oluşturur ve `dist\DimKit.zip` bağımsız kurulum paketini hazırlar. ZIP içindeki exe ve betikler kurulum için yeterlidir; kaynak kod, Cargo veya depo klasörü gerekmez. Kurulu uygulama ve kullanıcı ayarları build sırasında silinmez. Paket içindeki kullanıcı yönergeleri `PACKAGE_README.md` dosyasından oluşturulur.

## Komut Satırı (CLI)
```powershell
DimKit.exe --list                # Monitörleri, parlaklık ve kontrastları listele
DimKit.exe --diagnose            # WMI & DDC/CI tanılama çıktısı
DimKit.exe --set 60              # Tüm ekranları %60 yap
DimKit.exe --set VG249QM5A 75    # Belirli monitörü %75 yap
DimKit.exe --minimized           # Sistem tepsisinde gizli başlat
```

`--set` komutunu kullanmadan önce DimKit'ü sistem tepsisinden kapatın. Yazılım karartmada artırma kapalıyken `--set 100`, komut satırının uyguladığı eğri hâlâ etkinse önceki gamma eğrisini geri yükler.
