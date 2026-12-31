@echo off
setlocal
chcp 65001 >nul
set "SCRIPT=%~dp0launcher.ps1"
if not exist "%SCRIPT%" (
    echo [ERROR] Launcher script not found: %SCRIPT%
    pause
    exit /b 1
)

where pwsh.exe >nul 2>&1
if %ERRORLEVEL%==0 (
    pwsh.exe -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" %*
    if errorlevel 1 pause
    exit /b %ERRORLEVEL%
)

if defined AFD_RUST_DEV_ROOT if exist "%AFD_RUST_DEV_ROOT%\pwsh\pwsh.exe" (
    "%AFD_RUST_DEV_ROOT%\pwsh\pwsh.exe" -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" %*
    if errorlevel 1 pause
    exit /b %ERRORLEVEL%
)

echo [ERROR] PowerShell 7 (pwsh.exe) not found in PATH.
pause
exit /b 1
