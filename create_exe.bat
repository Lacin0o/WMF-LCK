@echo off
setlocal
chcp 65001 >nul
cd /d "%~dp0"
title WMF Control - LCK Edition: build

echo.
echo  ==========================================
echo   WMF Control - LCK Edition : build exe
echo  ==========================================
echo.

where cargo >nul 2>&1
if errorlevel 1 goto :no_rust

echo [1/3] Kompilujem release build...
echo       Prvy build stahuje kniznice a trva 5-10 minut, dalsie su rychle.
echo.
cargo build --release
if errorlevel 1 goto :fail

echo.
echo [2/3] Kopirujem do priecinka dist ...
if not exist dist mkdir dist
copy /y "target\release\wmf-control.exe" "dist\" >nul
if errorlevel 1 goto :fail
copy /y "driver\inpoutx64.dll" "dist\" >nul

echo [3/3] Hotovo:
echo       %cd%\dist\wmf-control.exe
echo       %cd%\dist\inpoutx64.dll
echo.
echo Spusti dist\wmf-control.exe - bezaca verzia sa sama korektne ukonci a odovzda riadenie novej.
start "" explorer "%cd%\dist"
pause
exit /b 0

:no_rust
echo Rust - prikaz cargo - nie je nainstalovany.
echo.
echo Mozem ho nainstalovat cez winget:
echo   - Rustup, cize Rust kompilator
echo   - Visual Studio 2022 Build Tools s C++, ktore Rust na Windows potrebuje, cca 3-4 GB
echo.
choice /c AN /m "Nainstalovat teraz? A = ano, N = nie"
if errorlevel 2 goto :manual
winget install -e --id Rustlang.Rustup --accept-source-agreements --accept-package-agreements
winget install -e --id Microsoft.VisualStudio.2022.BuildTools --accept-source-agreements --accept-package-agreements --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
echo.
echo Instalacia skoncila. ZATVOR toto okno a spusti create_exe.bat znova,
echo aby Windows nacital novu cestu k Rustu.
pause
exit /b 0

:manual
echo.
echo Rucna instalacia:
echo   1. https://rustup.rs  - stiahni a spusti rustup-init.exe, zvol predvolenu instalaciu
echo   2. Visual Studio Build Tools - pracovne zatazenie "Desktop development with C++"
echo Potom spusti create_exe.bat znova.
pause
exit /b 1

:fail
echo.
echo BUILD ZLYHAL - skopiruj chybove hlasky vyssie, hlavne riadky zacinajuce na error.
pause
exit /b 1
