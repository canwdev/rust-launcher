@echo off
rem Development run. Debug build by default (fast to compile);
rem pass "release" to run the release build (for startup and memory checks).
rem Auto restart: cargo install cargo-watch, then run: cargo watch -x run
setlocal
if /i "%~1"=="release" (
  cargo run --release
) else (
  cargo run
)
exit /b %errorlevel%
