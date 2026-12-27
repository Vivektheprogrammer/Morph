@echo off
title Morph Uninstaller
echo ========================================================
echo   Morph - Uninstaller
echo ========================================================
echo.
echo Removing Windows File Explorer context menu entries...
"%~dp0morph.exe" unregister
echo.
echo Cleaning temporary preview cache...
if exist "%TEMP%\morph_thumbs" rmdir /s /q "%TEMP%\morph_thumbs"
echo.
echo [OK] Morph has been completely removed from Windows!
echo You can now safely delete this folder.
echo.
pause
