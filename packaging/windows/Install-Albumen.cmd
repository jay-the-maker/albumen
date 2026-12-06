@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Install-Albumen.ps1"
if errorlevel 1 pause
