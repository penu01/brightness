# DimKit Kurulum Paketi

## Kurulum
**Önceki sürümden geçiş:** Önceki sürümü tamamen kapatın ve otomatik başlatmasını devre dışı bırakın. Ayarlar otomatik olarak taşınmaz; önceki sürüm ve DimKit aynı anda ekranları denetlememelidir.

1. ZIP dosyasının tamamını bir klasöre çıkarın.
2. Klasördeki `install.bat` dosyasını çalıştırın.
3. Uygulama `%LOCALAPPDATA%\DimKit` konumuna kurulur ve Başlat Menüsü kısayolu oluşturulur.

## Kaldırma
Kurulum paketindeki `uninstall.bat` dosyasını çalıştırın. Kullanıcı ayarları `%APPDATA%\DimKit\config.json` konumunda korunur.

## Gereksinimler
64 bit Windows 10 veya Windows 11. Parlaklık ve kontrast kontrolü monitörün ve bağlantı türünün desteğine bağlıdır.

## Grafik uyumluluğu

DimKit arayüzü sırasıyla OpenGL, Direct3D 12, Direct3D 11 ve Direct3D 9 ile açmayı dener. Belirli bir sürümü denemek için DimKit’i sistem tepsisinden kapatın. ZIP’i çıkardığınız klasörde PowerShell’den `.\DimKit.exe --dx11` veya `.\DimKit.exe --dx9` komutunu çalıştırın. Direct3D 12 için `--dx12` veya `--compat` kullanın. Direct3D 9 ve 11 için ZIP’teki DLL’ler `DimKit.exe` ile aynı klasörde durmalıdır.

Arayüzü açmadan monitörleri listelemek için `.\DimKit.exe --list`, parlaklığı ayarlamak için `.\DimKit.exe --set 60` komutunu kullanabilirsiniz.
