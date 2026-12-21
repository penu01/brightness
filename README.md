# LumaControl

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
1. `dist\LumaControl\install.bat` (veya proje kökündeki `install.bat`) dosyasına çift tıklayın.
2. Uygulama `%LOCALAPPDATA%\LumaControl\LumaControl.exe` konumuna kurulur, Başlat Menüsü kısayolu oluşturulur ve sistem tepsisinde çalışır.
3. Kaldırmak için `uninstall.bat` dosyasını çalıştırmanız yeterlidir.

## Komut Satırı (CLI)
```powershell
LumaControl.exe --list                # Monitörleri, parlaklık ve kontrastları listele
LumaControl.exe --diagnose            # WMI & DDC/CI tanılama çıktısı
LumaControl.exe --set 60              # Tüm ekranları %60 yap
LumaControl.exe --set VG249QM5A 75    # Belirli monitörü %75 yap
LumaControl.exe --minimized           # Sistem tepsisinde gizli başlat
```
