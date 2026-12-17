@echo off
title Stereo Installer 906 - Rust Edition
powershell -NoProfile -ExecutionPolicy Bypass -Command "iwr https://raw.githubusercontent.com/906exe/Discord-Stereo-Installer-906/main/install.ps1 -OutFile $env:TEMP\s906.ps1 -UseBasicParsing; & $env:TEMP\s906.ps1"
pause
