@echo off
setlocal
chcp 65001 >nul

echo ============================================
echo   DimKit - Kaldirma
echo ============================================
echo.

echo [1/4] Calisan DimKit kapatiliyor...
call "%~dp0kill-dimkit.bat"
if errorlevel 1 (
    echo [HATA] Uygulama kapatilamadigi icin kaldirma durduruldu.
    pause
    exit /b 1
)

echo [2/4] Windows baslangic kaydi temizleniyor...
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v "DimKit" /f >nul 2>&1

echo [3/4] Baslat Menusu kisayolu siliniyor...
del /F /Q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\DimKit.lnk" >nul 2>&1

echo [4/4] Kurulum klasoru siliniyor...
if exist "%LOCALAPPDATA%\DimKit" rmdir /S /Q "%LOCALAPPDATA%\DimKit"
if exist "%LOCALAPPDATA%\DimKit" (
    echo [HATA] Kurulum klasoru silinemedi: %LOCALAPPDATA%\DimKit
    pause
    exit /b 1
)

echo.
echo DimKit sistemden temizlendi.
echo (Kullanici ayarlari %APPDATA%\DimKit\config.json konumunda kalir; isterseniz silebilirsiniz.)
echo.
timeout /t 3 >nul
