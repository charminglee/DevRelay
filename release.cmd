@echo off
setlocal EnableExtensions DisableDelayedExpansion
pushd "%~dp0" || exit /b 1

if not exist ".tmp\" mkdir ".tmp" || goto :failed
set "TEMP=%CD%\.tmp"
set "TMP=%TEMP%"
cargo build --workspace --bins --release --locked --target-dir build || goto :failed

if not exist "release\" mkdir "release" || goto :failed
copy /b /y "build\release\DevRelayNode.exe" "release\DevRelayNode.exe" >nul || goto :failed

rem The controller daemon can still have the previous EXE open.
copy /b /y "build\release\DevRelay.exe" "release\DevRelay.exe" >nul 2>&1 && goto :update
fc.exe /b "build\release\DevRelay.exe" "release\DevRelay.exe" >nul && goto :update
if errorlevel 2 goto :failed
set "previous=.tmp\DevRelay-%RANDOM%-%RANDOM%.exe"
move "release\DevRelay.exe" "%previous%" >nul || goto :failed
copy /b /y "build\release\DevRelay.exe" "release\DevRelay.exe" >nul || (
    move /y "%previous%" "release\DevRelay.exe" >nul
    goto :failed
)

:update
echo release\DevRelay.exe
echo release\DevRelayNode.exe
echo Updating legion...
.\release\DevRelay.exe --device legion update-node
set "rc=%errorlevel%"
popd
exit /b %rc%

:failed
popd
exit /b 1
