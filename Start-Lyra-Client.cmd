@echo off
pushd "%~dp0"
cargo run --locked -p lyra-client --bin lyra-client -- serve %*
set "LYRA_EXIT=%ERRORLEVEL%"
popd
if not "%LYRA_EXIT%"=="0" pause
exit /b %LYRA_EXIT%
