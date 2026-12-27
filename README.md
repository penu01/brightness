# DimKit

DimKit, Windows 10 ve 11 (x64) için bir ekran parlaklığı ve kontrast denetleyicisidir. Saat yanındaki güneş simgesine tıklayarak ekran denetimlerini açabilirsiniz.

[Kurulum dosyasını indir](https://github.com/penu01/brightness/releases/latest/download/DimKit-Setup.exe) · [ZIP paketini indir](https://github.com/penu01/brightness/releases/latest/download/DimKit.zip) · [Sürüm notları](https://github.com/penu01/brightness/releases)

## Özellikler

- **Sistem tepsisi paneli.** Açık ve koyu görev çubuklarına uygun güneş simgesinden açılır. Dışarı tıklayınca gizlenir.
- **Dahili ekranlar.** Donanım parlaklığını Windows WMI üzerinden ayarlar.
- **Harici monitörler.** Monitör ve bağlantı destekliyorsa DDC/CI üzerinden parlaklığı ve kontrastı ayarlar. Monitörün kendi menüsünde DDC/CI seçeneğini açmanız gerekebilir.
- **Ekran başına sınırlar.** Parlaklık ve varsa kontrast için ayrı alt ve üst sınırlar ayarlayabilirsiniz.
- **Senkronize veya bağımsız kontrol.** Parlaklığı tüm ekranlarda birlikte veya ekran başına ayrı ayarlayabilirsiniz.
- **Sürüklemeyi bırakınca uygula.** Bu seçenek açıkken sürükleme sırasında seçtiğiniz değer fareyi bıraktığınızda uygulanır.
- **Yazılımsal karartma ve artırma.** Donanım parlaklık kontrolü kullanılamadığında gamma ile görüntü karartılabilir. Deneysel yazılımsal artırma orta tonları aydınlatır.
- **Windows ile otomatik başlatma.** Sistem tepsisi menüsünden açılıp kapatılabilir. İkinci kez açtığınızda mevcut DimKit paneli gösterilir.

## Kurulum

**EXE ile kurulum.** `DimKit-Setup.exe` dosyasını açıp kurulum adımlarını izleyin. Kurulum çevrimdışı çalışır ve yönetici izni gerektirmez. Uygulama `%LOCALAPPDATA%\DimKit` klasörüne kurulur.

**ZIP ile kurulum.** `DimKit.zip` arşivinin tamamını bir klasöre çıkarıp `install.bat` dosyasını çalıştırın.

**Güncelleme.** Sistem tepsisindeki DimKit menüsünden **Çıkış**'ı seçin, ardından yeni paketi çalıştırın. DimKit'ten önceki uygulama ayrı kurulmuşsa onu kapatın ve otomatik başlatmasını devre dışı bırakın.

**Kaldırma.** EXE ile kurduysanız Başlat Menüsü'ndeki **DimKit Kaldır** kısayolunu veya Windows **Ayarlar → Uygulamalar** bölümünü kullanın. Bu işlem DimKit ayarlarını ve gamma kayıtlarını da siler. ZIP ile kurduysanız arşivden çıkardığınız `uninstall.bat` dosyasını çalıştırın. ZIP kaldırıcı kullanıcı ayarlarını korur.

## Derleme
Proje kökündeki `build.bat` eski debug/release Cargo çıktılarını ve önceki dağıtım dosyalarını temizler, release'i oluşturur ve `dist\DimKit.zip` bağımsız x64 kurulum paketini hazırlar. İlk paketlemede `stage-angle.ps1` Direct3D 9 ve 11 kitaplıklarını MSYS2’den indirip SHA-256 ile doğrular. Sonraki derlemeler `target\angle` önbelleğini kullanır. Kurulum için ZIP’in tamamını çıkarın. Paket içindeki kullanıcı yönergeleri `PACKAGE_README.md` dosyasından oluşturulur.

Tek dosyalı kurulum için `build.bat` sonrasında PowerShell’den `powershell -NoProfile -ExecutionPolicy Bypass -File .\build-setup.ps1` çalıştırın. Betik `dist\DimKit-Setup.exe` dosyasını üretir. NSIS, PATH üzerinde bulunamazsa ilk çalıştırmada doğrulanmış derleyici `target\setup-tools` altına indirilir. Setup ve ZIP ayrı dağıtım dosyalarıdır.

## Grafik uyumluluğu

Ayarlar → Grafik altyapısı altında **Otomatik** seçiliyken DimKit sırasıyla Direct3D 11, OpenGL, Direct3D 12 ve Direct3D 9 ile başlatmayı dener. Buradan bir altyapı seçip DimKit’i yeniden başlatabilirsiniz. Belirli bir Direct3D sürümünü komut satırından denemek için DimKit’i kapatıp `DimKit.exe --dx11`, `DimKit.exe --dx9` veya `DimKit.exe --dx12` komutunu çalıştırın. `--compat` seçeneği Direct3D 12’yi seçer. Direct3D 9 ve 11, paketle gelen ANGLE kitaplıklarını kullanır. Aşağıdaki komutlarla arayüzü açmadan ekranları listeleyebilir veya parlaklığı ayarlayabilirsiniz.

## Komut Satırı (CLI)
```powershell
DimKit.exe --list                # Monitörleri, parlaklık ve kontrastları listele
DimKit.exe --diagnose            # WMI & DDC/CI tanılama çıktısı
DimKit.exe --set 60              # Tüm ekranları %60 yap
DimKit.exe --set VG249QM5A 75    # Belirli monitörü %75 yap
DimKit.exe --minimized           # Sistem tepsisinde gizli başlat
```

`--set` komutunu kullanmadan önce DimKit'i sistem tepsisinden kapatın. Yazılım karartmada artırma kapalıyken `--set 100`, komut satırının uyguladığı eğri hâlâ etkinse önceki gamma eğrisini geri yükler.
