@echo off
setlocal

call :is_running
if errorlevel 1 (
    echo Calisan LumaControl sureci bulunamadi.
    exit /b 0
)

echo LumaControl normal sekilde kapatiliyor...
taskkill /IM LumaControl.exe >nul 2>&1
taskkill /IM luma-control.exe >nul 2>&1

for /L %%I in (1,1,5) do (
    call :is_running
    if errorlevel 1 goto :stopped
    timeout /t 1 /nobreak >nul
)

call :is_running
if errorlevel 1 goto :stopped

echo Uygulama yanit vermiyor; zorla kapatiliyor...
taskkill /F /IM LumaControl.exe >nul 2>&1
taskkill /F /IM luma-control.exe >nul 2>&1
timeout /t 2 /nobreak >nul
call :is_running
if not errorlevel 1 (
    echo [HATA] LumaControl kapatilamadi.
    exit /b 1
)

:stopped
echo LumaControl kapatildi.
exit /b 0

:is_running
tasklist /FI "IMAGENAME eq LumaControl.exe" /NH 2>nul | find /I "LumaControl.exe" >nul
if not errorlevel 1 exit /b 0
tasklist /FI "IMAGENAME eq luma-control.exe" /NH 2>nul | find /I "luma-control.exe" >nul
if not errorlevel 1 exit /b 0
exit /b 1
