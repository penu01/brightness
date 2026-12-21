@echo off
taskkill /F /IM LumaControl.exe >nul 2>&1
set "E1=%errorlevel%"
taskkill /F /IM luma-control.exe >nul 2>&1
set "E2=%errorlevel%"
if "%E1%"=="0" (
    echo LumaControl zorla kapatildi.
) else if "%E2%"=="0" (
    echo luma-control zorla kapatildi.
) else (
    echo Calisan LumaControl sureci bulunamadi.
)
timeout /t 2 >nul
