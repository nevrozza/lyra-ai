@echo off
call "%~dp0Build-Lyra-Client-App.cmd" -Install
if errorlevel 1 pause
exit /b %ERRORLEVEL%
