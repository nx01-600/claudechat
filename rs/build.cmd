@echo off
rem Runs cargo with what whisper.cpp needs to build (copied from claudeTalk): MSVC env, Ninja
rem instead of MSBuild (MSBuild trips over 260-char paths in the Vulkan shader build), a short
rem target dir, LLVM for bindgen and the Vulkan SDK.
rem   build.cmd cargo build --release      (binary: C:\ccb\release\remoteagent.exe)
rem   build.cmd cargo test --release
setlocal
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -property installationPath`) do set "VS=%%i"
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set "CMAKE_GENERATOR=Ninja"
for /d %%n in ("%LOCALAPPDATA%\Microsoft\WinGet\Packages\Ninja-build.Ninja*") do set "PATH=%%n;%PATH%"
set "PATH=%PATH%;%ProgramFiles%\CMake\bin;%ProgramFiles%\LLVM\bin;%LOCALAPPDATA%\Microsoft\WinGet\Links"
if not defined LIBCLANG_PATH set "LIBCLANG_PATH=%ProgramFiles%\LLVM\bin"
if not defined VULKAN_SDK for /d %%v in (C:\VulkanSDK\*) do set "VULKAN_SDK=%%v"
if not defined CARGO_TARGET_DIR set "CARGO_TARGET_DIR=C:\ccb"
pushd "%~dp0" || exit /b 1
%*
set RC=%ERRORLEVEL%
popd
exit /b %RC%
