@echo off
rem Without words, also by a double click, this opens the window.
rem With words it is the command line: litedroid start work
setlocal
rem The release has the program next to this file, the sources build it.
set "program=%~dp0litedroid.exe"
if exist "%program%" goto run
set "program=%~dp0target\release\litedroid.exe"
if exist "%program%" goto run

echo The program is not built yet. Building it takes a few minutes...
pushd "%~dp0"
cargo build --release
popd
if exist "%program%" goto run
echo.
echo It could not be built. Rust and Visual Studio 2022 with C++ are needed, see README.md.
if "%~1"=="" pause
exit /b 1

:run
if "%~1"=="" goto window
"%program%" %*
exit /b %errorlevel%

:window
start "litedroid" "%program%" ui
