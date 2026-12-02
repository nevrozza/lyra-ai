@echo off
pushd "%~dp0"
call npm.cmd --prefix frontend run prepare:ui
if errorlevel 1 (
    popd
    pause
    exit /b 1
)
cargo run --locked -p lyra-client --bin lyra-client -- serve %*
set "LYRA_EXIT=%ERRORLEVEL%"
popd
if not "%LYRA_EXIT%"=="0" pause
exit /b %LYRA_EXIT%
