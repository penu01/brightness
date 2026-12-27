@echo off
setlocal
chcp 65001 >nul

echo ============================================
echo   DimKit v1.0.6 - Kurulum
echo ============================================
echo.

set "SRC_EXE=%~dp0DimKit.exe"
if exist "%SRC_EXE%" goto :exe_found
set "SRC_EXE=%~dp0dist\DimKit\DimKit.exe"
if exist "%SRC_EXE%" goto :exe_found
set "SRC_EXE=%~dp0target\release\DimKit.exe"

:exe_found
if not exist "%SRC_EXE%" (
    echo [HATA] Release DimKit.exe bulunamadi.
    echo Kaynak projede build.bat dosyasini calistirin veya dagitim paketinin tamamini cikarin.
    pause
    exit /b 1
)

echo [1/4] Calisan DimKit kapatiliyor...
call "%~dp0kill-dimkit.bat"
if errorlevel 1 (
    echo [HATA] Uygulama kapatilamadi; kurulum durduruldu.
    pause
    exit /b 1
)

set "INSTALL_DIR=%LOCALAPPDATA%\DimKit"
echo [2/4] Release uygulamasi kopyalaniyor: %INSTALL_DIR%
if not exist "%INSTALL_DIR%" mkdir "%INSTALL_DIR%"
if not exist "%INSTALL_DIR%" (
    echo [HATA] Kurulum klasoru olusturulamadi.
    pause
    exit /b 1
)
copy /Y "%SRC_EXE%" "%INSTALL_DIR%\DimKit.exe" >nul
if errorlevel 1 (
    echo [HATA] Kopyalama basarisiz oldu.
    pause
    exit /b 1
)

for %%F in ("%SRC_EXE%") do set "SRC_DIR=%%~dpF"
for %%D in (libEGL.dll libGLESv2.dll libc++.dll libunwind.dll zlib1.dll) do (
    if exist "%SRC_DIR%%%D" (
        copy /Y "%SRC_DIR%%%D" "%INSTALL_DIR%\%%D" >nul
        if errorlevel 1 goto :graphics_copy_failed
    )
)
if exist "%SRC_DIR%graphics-licenses\" (
    if not exist "%INSTALL_DIR%\graphics-licenses\" mkdir "%INSTALL_DIR%\graphics-licenses"
    copy /Y "%SRC_DIR%graphics-licenses\*.txt" "%INSTALL_DIR%\graphics-licenses\" >nul
    if errorlevel 1 goto :graphics_copy_failed
)

echo [3/4] Baslat Menusu kisayolu olusturuluyor...
powershell -NoProfile -ExecutionPolicy Bypass -Command "$dir = $env:INSTALL_DIR; $exe = Join-Path $dir 'DimKit.exe'; $ws = New-Object -ComObject WScript.Shell; $sc = $ws.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'DimKit.lnk')); $sc.TargetPath = $exe; $sc.WorkingDirectory = $dir; $sc.Description = 'Windows Parlaklik ve Kontrast Kontrolu'; $sc.IconLocation = ($exe + ',0'); $sc.Save()"
if errorlevel 1 (
    echo [HATA] Baslat Menusu kisayolu olusturulamadi.
    pause
    exit /b 1
)

echo [4/4] DimKit baslatiliyor...
start "" "%INSTALL_DIR%\DimKit.exe"

echo.
echo Kurulum tamamlandi!
echo - Baslat Menusunden "DimKit" yazarak acabilirsiniz.
echo - Sag alttaki sistem tepsisinden parlaklik ve kontrasti yonetebilirsiniz.
echo - Windows ile otomatik baslatmak icin paneldeki Ayarlar (cark) menusunu kullanabilirsiniz.
echo.
timeout /t 4 >nul
exit /b 0

:graphics_copy_failed
echo [HATA] Direct3D 9 ve 11 kutuphaneleri kopyalanamadi.
pause
exit /b 1
