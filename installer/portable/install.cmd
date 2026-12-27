@echo off
title Morph Installer
echo ========================================================
echo   Morph - Lightweight Universal File Converter & Editor
echo ========================================================
echo.
echo Registering Windows File Explorer context menu...
"%~dp0morph.exe" register
if %errorlevel% neq 0 (
    echo [ERROR] Failed to register context menu.
    pause
    exit /b 1
)
echo.
echo [OK] Morph registered successfully!
echo.
echo - Right-click any PDF, image (PNG, JPG, WebP), or DOCX in File Explorer to convert.
echo - Double-click morph-ui.exe to launch the visual page editor.
echo.
pause
