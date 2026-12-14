# CMake toolchain file: build the Windows version of wvt with MinGW-w64 on
# Linux or macOS (docs/design/windows-port-plan.md, 9.3). It is for a
# compile check only. The release build of Windows uses MSVC (CUDA and the
# UHD libraries need MSVC).
#
#   cmake -S . -B build.mingw -DCMAKE_TOOLCHAIN_FILE=cmake/mingw-w64-x86_64.cmake
#
# Debian and Ubuntu: apt install mingw-w64. macOS: brew install mingw-w64.
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(_mingw x86_64-w64-mingw32)
# Debian and Ubuntu have two thread models; std::thread and std::mutex need posix.
find_program(CMAKE_C_COMPILER NAMES ${_mingw}-gcc-posix ${_mingw}-gcc REQUIRED)
find_program(CMAKE_CXX_COMPILER NAMES ${_mingw}-g++-posix ${_mingw}-g++ REQUIRED)
find_program(CMAKE_RC_COMPILER NAMES ${_mingw}-windres windres REQUIRED)
set(CMAKE_FIND_ROOT_PATH /usr/${_mingw} /opt/homebrew/opt/mingw-w64/toolchain-x86_64/${_mingw}
  /usr/local/opt/mingw-w64/toolchain-x86_64/${_mingw})
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)
# The C++ runtime in the program: wvt.exe then starts without the MinGW DLLs.
set(CMAKE_EXE_LINKER_FLAGS_INIT "-static -static-libgcc -static-libstdc++")
