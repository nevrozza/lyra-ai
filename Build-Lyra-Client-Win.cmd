@echo off
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0desktop\windows\Build-Client.ps1" %*
set "LYRA_EXIT=%ERRORLEVEL%"
if not "%LYRA_EXIT%"=="0" pause
exit /b %LYRA_EXIT%
