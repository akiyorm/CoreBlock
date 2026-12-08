@echo off
setlocal
title CoreBlock - Commit + Push

where powershell.exe >nul 2>nul
if errorlevel 1 (
    echo [HATA] powershell.exe bulunamadi. Windows PowerShell kurulu mu?
    pause
    exit /b 1
)

powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\coreblock-git-push.ps1" %*
endlocal
