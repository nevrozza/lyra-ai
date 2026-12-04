@echo off
powershell.exe -NoProfile -File "%~dp0Build-Lyra-Client-App.ps1" %*
exit /b %ERRORLEVEL%
