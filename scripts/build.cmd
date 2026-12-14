@echo off
rem Release build: copies the exe into build\ and prints its size.
setlocal
cargo build --release
if errorlevel 1 exit /b 1
if not exist build mkdir build
copy /y target\release\rust-launcher.exe build\rust-launcher.exe >nul
for %%F in (build\rust-launcher.exe) do echo build\rust-launcher.exe  %%~zF bytes
exit /b 0
