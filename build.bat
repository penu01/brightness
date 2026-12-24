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

echo [1/4] Onceki LumaControl derleme ciktilari temizleniyor...
cargo clean --package luma-control
if errorlevel 1 (
    echo [HATA] Eski debug derleme ciktilari temizlenemedi.
    popd
    pause
    exit /b 1
)

cargo clean --package luma-control --release
if errorlevel 1 (
    echo [HATA] Eski release derleme ciktilari temizlenemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0target\release\LumaControl.exe" del /F /Q "%~dp0target\release\LumaControl.exe"
if exist "%~dp0target\release\LumaControl.exe" (
    echo [HATA] Eski release LumaControl.exe silinemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0LumaControl.exe" del /F /Q "%~dp0LumaControl.exe"
if exist "%~dp0LumaControl.exe" (
    echo [HATA] Proje kokundeki eski LumaControl.exe silinemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0dist\LumaControl\LumaControl.exe" del /F /Q "%~dp0dist\LumaControl\LumaControl.exe"
if exist "%~dp0dist\LumaControl\LumaControl.exe" (
    echo [HATA] Dagitim klasorundeki eski LumaControl.exe silinemedi.
    popd
    pause
    exit /b 1
)

if exist "%~dp0dist\LumaControl.zip" del /F /Q "%~dp0dist\LumaControl.zip"
if exist "%~dp0dist\LumaControl.zip" (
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

if not exist "%~dp0target\release\LumaControl.exe" (
    echo [HATA] Derleme basarili gorunuyor ancak release exe bulunamadi.
    popd
    pause
    exit /b 1
)

if not exist "%~dp0dist\LumaControl" mkdir "%~dp0dist\LumaControl"
if errorlevel 1 (
    echo [HATA] Dagitim klasoru olusturulamadi.
    popd
    pause
    exit /b 1
)

echo [3/4] Bagimsiz kurulum paketi hazirlaniyor...
copy /Y "%~dp0target\release\LumaControl.exe" "%~dp0dist\LumaControl\LumaControl.exe" >nul
if errorlevel 1 (
    echo [HATA] Guncel exe dagitim klasorune kopyalanamadi.
    popd
    pause
    exit /b 1
)

copy /Y "%~dp0install.bat" "%~dp0dist\LumaControl\install.bat" >nul
if errorlevel 1 goto :package_copy_failed
copy /Y "%~dp0kill-luma.bat" "%~dp0dist\LumaControl\kill-luma.bat" >nul
if errorlevel 1 goto :package_copy_failed
copy /Y "%~dp0uninstall.bat" "%~dp0dist\LumaControl\uninstall.bat" >nul
if errorlevel 1 goto :package_copy_failed
copy /Y "%~dp0PACKAGE_README.md" "%~dp0dist\LumaControl\README.md" >nul
if errorlevel 1 goto :package_copy_failed

set "PACKAGE_DIR=%~dp0dist\LumaControl"
set "PACKAGE_ZIP=%~dp0dist\LumaControl.zip"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference = 'Stop'; Compress-Archive -Path (Join-Path $env:PACKAGE_DIR '*') -DestinationPath $env:PACKAGE_ZIP -CompressionLevel Optimal"
if errorlevel 1 (
    echo [HATA] Kurulum arsivi olusturulamadi.
    popd
    pause
    exit /b 1
)

echo [4/4] Tamamlandi.
echo Release: "%~dp0target\release\LumaControl.exe"
echo Dagitim paketi: "%~dp0dist\LumaControl.zip"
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
