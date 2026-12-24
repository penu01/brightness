@echo off
setlocal

call :is_running
if errorlevel 1 (
    echo Calisan DimKit sureci bulunamadi.
    exit /b 0
)

echo DimKit normal sekilde kapatiliyor...
taskkill /IM DimKit.exe >nul 2>&1

for /L %%I in (1,1,5) do (
    call :is_running
    if errorlevel 1 goto :stopped
    timeout /t 1 /nobreak >nul
)

call :is_running
if errorlevel 1 goto :stopped

echo Uygulama yanit vermiyor; zorla kapatiliyor...
taskkill /F /IM DimKit.exe >nul 2>&1
timeout /t 2 /nobreak >nul
call :is_running
if not errorlevel 1 (
    echo [HATA] DimKit kapatilamadi.
    exit /b 1
)

:stopped
echo DimKit kapatildi.
exit /b 0

:is_running
tasklist /FI "IMAGENAME eq DimKit.exe" /NH 2>nul | find /I "DimKit.exe" >nul
if not errorlevel 1 exit /b 0
exit /b 1
