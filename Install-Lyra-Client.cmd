@echo off
call "%~dp0Build-Lyra-Client-App.cmd" -Install
set "LYRA_EXIT=%ERRORLEVEL%"
if not "%LYRA_EXIT%"=="0" pause
exit /b %LYRA_EXIT%
