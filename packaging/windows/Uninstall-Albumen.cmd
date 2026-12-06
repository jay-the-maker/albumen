@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Uninstall-Albumen.ps1"
if errorlevel 1 pause
