@echo off
setlocal
chcp 65001 >nul

echo ============================================
echo   LumaControl - Kaldirma
echo ============================================
echo.

echo [1/4] Calisan LumaControl kapatiliyor...
call "%~dp0kill-luma.bat"
if errorlevel 1 (
    echo [HATA] Uygulama kapatilamadigi icin kaldirma durduruldu.
    pause
    exit /b 1
)

echo [2/4] Windows baslangic kaydi temizleniyor...
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v "LumaControl" /f >nul 2>&1

echo [3/4] Baslat Menusu kisayolu siliniyor...
del /F /Q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\LumaControl.lnk" >nul 2>&1

echo [4/4] Kurulum klasoru siliniyor...
if exist "%LOCALAPPDATA%\LumaControl" rmdir /S /Q "%LOCALAPPDATA%\LumaControl"
if exist "%LOCALAPPDATA%\LumaControl" (
    echo [HATA] Kurulum klasoru silinemedi: %LOCALAPPDATA%\LumaControl
    pause
    exit /b 1
)

echo.
echo LumaControl sistemden temizlendi.
echo (Kullanici ayarlari %APPDATA%\LumaControl\config.json konumunda kalir; isterseniz silebilirsiniz.)
echo.
timeout /t 3 >nul
