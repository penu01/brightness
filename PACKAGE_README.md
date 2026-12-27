# DimKit Kurulum Paketi

## Kurulum
Güncellemeden önce çalışan DimKit'i sistem tepsisindeki **Çıkış** seçeneğiyle kapatın.

- **Kurulum dosyası.** `DimKit-Setup.exe` dosyasını açın ve kurulum adımlarını izleyin.
- **ZIP arşivi.** Arşivin tamamını bir klasöre çıkarın ve içindeki `install.bat` dosyasını çalıştırın.

DimKit, yönetici izni gerektirmeden `%LOCALAPPDATA%\DimKit` konumuna kurulur ve Başlat Menüsü'ne kısayol ekler. Ekran denetimlerini açmak için saat yanındaki güneş simgesine tıklayın.

## Kaldırma
- **Kurulum dosyasıyla yüklediyseniz** Başlat Menüsü'ndeki **DimKit Kaldır** kısayolunu kullanın. Bu işlem DimKit ayarlarını da siler.
- **ZIP ile yüklediyseniz** arşivden çıkardığınız `uninstall.bat` dosyasını çalıştırın. Ayarlar `%APPDATA%\DimKit\config.json` konumunda korunur.

## Gereksinimler
64 bit Windows 10 veya Windows 11. Parlaklık ve kontrast kontrolü monitörün ve bağlantı türünün desteğine bağlıdır.

## Grafik uyumluluğu

Ayarlar → Grafik altyapısı altında **Otomatik** seçiliyken DimKit sırasıyla Direct3D 11, OpenGL, Direct3D 12 ve Direct3D 9 ile açmayı dener. Buradan bir altyapı seçip DimKit’i yeniden başlatabilirsiniz. Belirli bir Direct3D sürümünü komut satırından denemek için DimKit’i sistem tepsisinden kapatın. ZIP’i çıkardığınız klasörde PowerShell’den `.\DimKit.exe --dx11` veya `.\DimKit.exe --dx9` komutunu çalıştırın. Direct3D 12 için `--dx12` veya `--compat` kullanın. Direct3D 9 ve 11 için ZIP’teki DLL’ler `DimKit.exe` ile aynı klasörde durmalıdır.

Arayüzü açmadan monitörleri listelemek için `.\DimKit.exe --list`, parlaklığı ayarlamak için `.\DimKit.exe --set 60` komutunu kullanabilirsiniz.
