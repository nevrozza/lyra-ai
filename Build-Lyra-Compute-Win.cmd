@echo off
start "Lyra Compute build" "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -STA -ExecutionPolicy Bypass -File "%~dp0windows\Start-Compute.ps1" -HideStartupConsole -Rebuild %*
