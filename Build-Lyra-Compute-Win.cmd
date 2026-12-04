@echo off
setlocal
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -STA -ExecutionPolicy Bypass -File "%~dp0windows\Build.ps1" -Application Compute %*
set "LYRA_EXIT=%ERRORLEVEL%"
echo.
if "%LYRA_EXIT%"=="0" (
    echo Lyra Compute build completed successfully.
    echo Open "%~dp0target\windows-compute\Lyra Compute.lnk" manually.
) else (
    echo Lyra Compute build failed ^(exit %LYRA_EXIT%^).
)
echo.
pause
exit /b %LYRA_EXIT%
