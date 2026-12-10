@echo off
cd /d "%~dp0"
echo Building mitt-app (first run downloads deps)...
cargo build --release
if errorlevel 1 (
  echo BUILD FAILED
  pause
  exit /b 1
)
echo Starting...
.\target\release\mitt-app.exe
