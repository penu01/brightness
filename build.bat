@echo off
setlocal
chcp 65001 >nul
pushd "%~dp0"
if errorlevel 1 (
    echo [HATA] Proje klasorune gecilemedi.
    exit /b 1
)

where rc.exe >nul 2>&1
if errorlevel 1 call :setup_sdk_rc

echo [1/4] Onceki DimKit derleme ciktilari temizleniyor...
cargo clean --package dimkit
if errorlevel 1 (
    echo [HATA] Eski debug derleme ciktilari temizlenemedi.
    popd
    pause
    exit /b 1
)

cargo clean --package dimkit --release
if errorlevel 1 (
    echo [HATA] Eski release derleme ciktilari temizlenemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0target\release\DimKit.exe" del /F /Q "%~dp0target\release\DimKit.exe"
if exist "%~dp0target\release\DimKit.exe" (
    echo [HATA] Eski release DimKit.exe silinemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0DimKit.exe" del /F /Q "%~dp0DimKit.exe"
if exist "%~dp0DimKit.exe" (
    echo [HATA] Proje kokundeki eski DimKit.exe silinemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0dist\DimKit\DimKit.exe" del /F /Q "%~dp0dist\DimKit\DimKit.exe"
if exist "%~dp0dist\DimKit\DimKit.exe" (
    echo [HATA] Dagitim klasorundeki eski DimKit.exe silinemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0dist\DimKit.zip" del /F /Q "%~dp0dist\DimKit.zip"
if exist "%~dp0dist\DimKit.zip" (
    echo [HATA] Eski dagitim arsivi silinemedi.
    popd
    pause
    exit /b 1
)

echo [2/4] Release surumu derleniyor...
cargo build --release --locked --offline
if errorlevel 1 (
    echo [HATA] Release derlemesi basarisiz oldu.
    popd
    pause
    exit /b 1
)

if not exist "%~dp0target\release\DimKit.exe" (
    echo [HATA] Derleme basarili gorunuyor ancak release exe bulunamadi.
    popd
    pause
    exit /b 1
)

if not exist "%~dp0dist\DimKit" mkdir "%~dp0dist\DimKit"
if errorlevel 1 (
    echo [HATA] Dagitim klasoru olusturulamadi.
    popd
    pause
    exit /b 1
)

echo [3/4] Bagimsiz kurulum paketi hazirlaniyor...
copy /Y "%~dp0target\release\DimKit.exe" "%~dp0dist\DimKit\DimKit.exe" >nul
if errorlevel 1 (
    echo [HATA] Guncel exe dagitim klasorune kopyalanamadi.
    popd
    pause
    exit /b 1
)

copy /Y "%~dp0install.bat" "%~dp0dist\DimKit\install.bat" >nul
if errorlevel 1 goto :package_copy_failed
copy /Y "%~dp0kill-dimkit.bat" "%~dp0dist\DimKit\kill-dimkit.bat" >nul
if errorlevel 1 goto :package_copy_failed
copy /Y "%~dp0uninstall.bat" "%~dp0dist\DimKit\uninstall.bat" >nul
if errorlevel 1 goto :package_copy_failed
copy /Y "%~dp0PACKAGE_README.md" "%~dp0dist\DimKit\README.md" >nul
if errorlevel 1 goto :package_copy_failed
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0stage-angle.ps1" -Destination "%~dp0dist\DimKit"
if errorlevel 1 goto :package_copy_failed

set "PACKAGE_DIR=%~dp0dist\DimKit"
set "PACKAGE_ZIP=%~dp0dist\DimKit.zip"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference = 'Stop'; Compress-Archive -Path (Join-Path $env:PACKAGE_DIR '*') -DestinationPath $env:PACKAGE_ZIP -CompressionLevel Optimal"
if errorlevel 1 (
    echo [HATA] Kurulum arsivi olusturulamadi.
    popd
    pause
    exit /b 1
)

echo [4/4] Tamamlandi.
echo Release: "%~dp0target\release\DimKit.exe"
echo Dagitim paketi: "%~dp0dist\DimKit.zip"
popd
exit /b 0

:package_copy_failed
echo [HATA] Kurulum dosyalari dagitim klasorune kopyalanamadi.
popd
pause
exit /b 1

:setup_sdk_rc
set "SDK_RC_DIR="
for /f "delims=" %%D in ('dir /b /ad /o-n "%ProgramFiles(x86)%\Windows Kits\10\bin" 2^>nul') do (
    if not defined SDK_RC_DIR if exist "%ProgramFiles(x86)%\Windows Kits\10\bin\%%D\x64\rc.exe" set "SDK_RC_DIR=%ProgramFiles(x86)%\Windows Kits\10\bin\%%D\x64"
)
if defined SDK_RC_DIR set "PATH=%SDK_RC_DIR%;%PATH%"
exit /b 0
