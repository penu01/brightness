@echo off
setlocal
chcp 65001 >nul

echo ============================================
echo   LumaControl - Kaldirma
echo ============================================
echo.

echo [1/4] Calisan LumaControl kapatiliyor...
taskkill /F /IM LumaControl.exe >nul 2>&1
taskkill /F /IM luma-control.exe >nul 2>&1

echo [2/4] Windows baslangic kaydi temizleniyor...
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v "LumaControl" /f >nul 2>&1

echo [3/4] Baslat Menusu kisayolu siliniyor...
del /F /Q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\LumaControl.lnk" >nul 2>&1

echo [4/4] Kurulum klasoru siliniyor...
rmdir /S /Q "%LOCALAPPDATA%\LumaControl" >nul 2>&1

echo.
echo LumaControl sistemden temizlendi.
echo (Kullanici ayarlari %APPDATA%\LumaControl\config.json konumunda kalir; isterseniz silebilirsiniz.)
echo.
timeout /t 3 >nul
