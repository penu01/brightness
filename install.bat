@echo off
setlocal
chcp 65001 >nul

echo ============================================
echo   LumaControl v1.0.0 - Kurulum
echo ============================================
echo.

set "SRC_EXE="
if exist "%~dp0LumaControl.exe" set "SRC_EXE=%~dp0LumaControl.exe"
if not defined SRC_EXE if exist "%~dp0target\release\LumaControl.exe" set "SRC_EXE=%~dp0target\release\LumaControl.exe"

if not defined SRC_EXE (
    echo [HATA] LumaControl.exe bulunamadi!
    pause
    exit /b 1
)

echo [1/4] Calisan eski surecler kapatiliyor...
taskkill /F /IM LumaControl.exe >nul 2>&1
taskkill /F /IM luma-control.exe >nul 2>&1

set "INSTALL_DIR=%LOCALAPPDATA%\LumaControl"
echo [2/4] Uygulama kopyalaniyor: %INSTALL_DIR%
if not exist "%INSTALL_DIR%" mkdir "%INSTALL_DIR%"
copy /Y "%SRC_EXE%" "%INSTALL_DIR%\LumaControl.exe" >nul
if errorlevel 1 (
    echo [HATA] Kopyalama basarisiz oldu.
    pause
    exit /b 1
)

echo [3/4] Baslat Menusu kisayolu olusturuluyor...
powershell -NoProfile -ExecutionPolicy Bypass -Command "$dir = $env:INSTALL_DIR; $exe = Join-Path $dir 'LumaControl.exe'; $ws = New-Object -ComObject WScript.Shell; $sc = $ws.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'LumaControl.lnk')); $sc.TargetPath = $exe; $sc.WorkingDirectory = $dir; $sc.Description = 'Windows Parlaklik ve Kontrast Kontrolu'; $sc.IconLocation = ($exe + ',0'); $sc.Save()"

echo [4/4] LumaControl baslatiliyor...
start "" "%INSTALL_DIR%\LumaControl.exe"

echo.
echo Kurulum tamamlandi!
echo - Baslat Menusunden "LumaControl" yazarak acabilirsiniz.
echo - Sag alttaki sistem tepsisinden parlaklik ve kontrasti yonetebilirsiniz.
echo - Windows ile otomatik baslatmak icin paneldeki Ayarlar (cark) menusunu kullanabilirsiniz.
echo.
timeout /t 4 >nul
