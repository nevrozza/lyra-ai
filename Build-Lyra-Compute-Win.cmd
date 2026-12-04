@echo off
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -STA -ExecutionPolicy Bypass -File "%~dp0windows\Build.ps1" -Application Compute %*
set "LYRA_EXIT=%ERRORLEVEL%"
if not "%LYRA_EXIT%"=="0" pause
exit /b %LYRA_EXIT%
