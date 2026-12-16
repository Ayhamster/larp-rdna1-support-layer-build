@echo off
setlocal
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0bin\launch.ps1" %*
set "result=%errorlevel%"
pause
exit /b %result%
