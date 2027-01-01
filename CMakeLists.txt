cmake_minimum_required(VERSION 3.16)
project(wvt LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()
# CMake's Release flags for GCC and Clang are -O3 -DNDEBUG. They are not set
# here, so flags from the user or a distribution package stay (issue #54).

# Sanitizer builds for the self-checks (issue #52): "address" is ASan with
# UBSan, "thread" is TSan (the two cannot be combined). Every target gets the
# flags, so one option builds wvt, the tools and the self-checks. CUDA code
# does not: nvcc does not know these flags.
set(WVT_SANITIZE "" CACHE STRING "Build with sanitizers: address (ASan + UBSan), thread (TSan), or empty for none")
set_property(CACHE WVT_SANITIZE PROPERTY STRINGS "" address thread)
if(WVT_SANITIZE STREQUAL "address")
  set(WVT_SAN_FLAGS -fsanitize=address,undefined -fno-sanitize-recover=undefined)
elseif(WVT_SANITIZE STREQUAL "thread")
  set(WVT_SAN_FLAGS -fsanitize=thread)
elseif(WVT_SANITIZE)
  message(FATAL_ERROR "WVT_SANITIZE must be address, thread or empty (got '${WVT_SANITIZE}')")
endif()
if(WVT_SAN_FLAGS)
  add_compile_options("$<$<COMPILE_LANGUAGE:C,CXX,OBJC,OBJCXX>:${WVT_SAN_FLAGS};-fno-omit-frame-pointer;-g>")
  add_link_options(${WVT_SAN_FLAGS})
  message(STATUS "wvt: sanitizers enabled (${WVT_SANITIZE}: ${WVT_SAN_FLAGS})")
endif()

# Keep the build folder's absolute path out of __FILE__ strings (issue #121):
# libzmq's assertions held one for each of its sources. Paths in the source
# folder become relative to it, and paths in the build folder start with
# build/. This changes only __FILE__, not the debug information, so a
# debugger still finds the sources. The last matching map wins, and the build
# folder is often inside the source folder, so it comes second. It applies to
# the targets of this folder and its subfolders (libzmq is one).
include(CheckCCompilerFlag)
check_c_compiler_flag("-fmacro-prefix-map=/a=b" WVT_HAVE_MACRO_PREFIX_MAP)
if(WVT_HAVE_MACRO_PREFIX_MAP)
  add_compile_options("$<$<COMPILE_LANGUAGE:C,CXX,OBJC,OBJCXX>:-fmacro-prefix-map=${CMAKE_SOURCE_DIR}/=;-fmacro-prefix-map=${CMAKE_BINARY_DIR}/=build/>")
endif()

# Warnings for wvt's own code (not third_party/). WVT_WERROR makes them errors;
# CI uses it.
option(WVT_WERROR "Treat compiler warnings in wvt's own code as errors" OFF)
if(MSVC)
  # /W4 is about the same as -Wall -Wextra. C4100 is -Wunused-parameter.
  # These warnings are off, because GCC and Clang do not give them with
  # -Wall -Wextra, and the code was written for GCC and Clang
  # (docs/design/windows-port-plan.md, Phase 2):
  #   C4244, C4267  narrowing conversions (-Wconversion)
  #   C4456, C4457, C4458  a name hides another name (-Wshadow)
  #   C4127  a conditional expression is constant
  set(WVT_WARNINGS /W4 /wd4100 /wd4244 /wd4267 /wd4456 /wd4457 /wd4458 /wd4127)
  if(WVT_WERROR)
    list(APPEND WVT_WARNINGS /WX)
  endif()
else()
  set(WVT_WARNINGS -Wall -Wextra -Wno-unused-parameter)
  if(WVT_WERROR)
    list(APPEND WVT_WARNINGS -Werror)
  endif()
endif()

# Windows (docs/design/windows-port-plan.md): M_PI, no min/max macros from
# <windows.h>, and UTF-8 source and execution character sets with MSVC.
if(WIN32)
  add_compile_definitions(_USE_MATH_DEFINES NOMINMAX WIN32_LEAN_AND_MEAN _CRT_SECURE_NO_WARNINGS
    _WIN32_WINNT=0x0A00)
endif()
if(MSVC)
  add_compile_options("$<$<COMPILE_LANGUAGE:C,CXX>:/utf-8;/permissive-;/Zc:__cplusplus;/bigobj>")
endif()

set(IMGUI_DIR  ${CMAKE_SOURCE_DIR}/third_party/imgui)
set(IMPLOT_DIR ${CMAKE_SOURCE_DIR}/third_party/implot)

# ---------------------------------------------------------------------------
# The window. Linux: X11 + GLX.
# Windows: a Win32 window with WGL (docs/design/windows-port-plan.md).
# macOS: a Cocoa window with NSOpenGL (docs/design/macos-native-plan.md, issue
# #135), or with WVT_MACOS_WINDOW=x11 an X11 client of XQuartz: that build
# links XQuartz's libGL/libX11, not the OpenGL framework.
# ---------------------------------------------------------------------------
set(WVT_MACOS_WINDOW cocoa CACHE STRING "The macOS window: cocoa (native) or x11 (XQuartz)")
set_property(CACHE WVT_MACOS_WINDOW PROPERTY STRINGS cocoa x11)
set(WVT_COCOA FALSE)
if(WIN32)
  find_package(OpenGL REQUIRED)
  set(PLATFORM_LIBS OpenGL::GL gdi32 user32 shell32 ole32 uuid comdlg32)
  set(WVT_WINDOW_SRC src/app/platform_win32.cpp)
elseif(APPLE AND WVT_MACOS_WINDOW STREQUAL "cocoa")
  enable_language(OBJCXX)
  set(WVT_COCOA TRUE)
  set(PLATFORM_INCLUDES "")
  set(PLATFORM_LIBS "-framework Cocoa" "-framework OpenGL" "-framework QuartzCore")
  set(WVT_WINDOW_SRC src/app/platform_cocoa.mm)
  set_source_files_properties(src/app/platform_cocoa.mm PROPERTIES COMPILE_OPTIONS "-fobjc-arc")
  message(STATUS "wvt: macOS window: Cocoa (no XQuartz)")
elseif(APPLE)
  if(NOT WVT_MACOS_WINDOW STREQUAL "x11")
    message(FATAL_ERROR "WVT_MACOS_WINDOW must be cocoa or x11, not '${WVT_MACOS_WINDOW}'")
  endif()
  message(STATUS "wvt: macOS window: X11 (XQuartz)")
  set(X11_ROOT /opt/X11 CACHE PATH "XQuartz install prefix")
  if(NOT EXISTS ${X11_ROOT}/lib/libX11.dylib)
    message(FATAL_ERROR "XQuartz not found at ${X11_ROOT} (install from https://www.xquartz.org)")
  endif()
  set(PLATFORM_INCLUDES ${X11_ROOT}/include)
  set(PLATFORM_LIBS ${X11_ROOT}/lib/libX11.dylib ${X11_ROOT}/lib/libGL.dylib)
  set(WVT_WINDOW_SRC src/app/platform_x11.cpp)
else()
  find_package(X11 REQUIRED)
  # LEGACY selects libGL.so, which provides both GL and GLX entry points.
  set(OpenGL_GL_PREFERENCE LEGACY)
  find_package(OpenGL REQUIRED)
  set(PLATFORM_LIBS X11::X11 OpenGL::GL)
  set(WVT_WINDOW_SRC src/app/platform_x11.cpp)
endif()
# Every platform: the backend selection and the headless backend (--headless).
list(APPEND WVT_WINDOW_SRC src/app/platform_window.cpp src/app/platform_headless.cpp)
find_package(Threads REQUIRED)
if(APPLE)
  # dsp.cpp uses Accelerate (vDSP) for the FFT; every target that builds it needs it.
  link_libraries("-framework Accelerate")
endif()

# Embed a TTF font so the binary is self-contained.
set(FONT_TTF ${IMGUI_DIR}/misc/fonts/Roboto-Medium.ttf)
set(FONT_CPP ${CMAKE_BINARY_DIR}/embedded_font.cpp)
add_custom_command(
  OUTPUT ${FONT_CPP}
  COMMAND ${CMAKE_COMMAND} -DIN=${FONT_TTF} -DOUT=${FONT_CPP} -P ${CMAKE_SOURCE_DIR}/cmake/embed.cmake
  DEPENDS ${FONT_TTF} ${CMAKE_SOURCE_DIR}/cmake/embed.cmake)

# The app icon (assets/wvt-icon.png, made by tools/icon/make_icon.py). The
# Cocoa window shows it in the Dock also when wvt runs outside wvt.app.
if(WVT_COCOA)
  set(ICON_PNG ${CMAKE_SOURCE_DIR}/assets/wvt-icon.png)
  set(ICON_CPP ${CMAKE_BINARY_DIR}/embedded_icon.cpp)
  add_custom_command(
    OUTPUT ${ICON_CPP}
    COMMAND ${CMAKE_COMMAND} -DIN=${ICON_PNG} -DOUT=${ICON_CPP} -DSYMBOL=g_embedded_icon_png
            -P ${CMAKE_SOURCE_DIR}/cmake/embed.cmake
    DEPENDS ${ICON_PNG} ${CMAKE_SOURCE_DIR}/cmake/embed.cmake)
endif()

# The author's GitHub picture for the About window.
set(AVATAR_PNG ${CMAKE_SOURCE_DIR}/assets/github-avatar.png)
set(AVATAR_CPP ${CMAKE_BINARY_DIR}/embedded_avatar.cpp)
add_custom_command(
  OUTPUT ${AVATAR_CPP}
  COMMAND ${CMAKE_COMMAND} -DIN=${AVATAR_PNG} -DOUT=${AVATAR_CPP} -DSYMBOL=g_embedded_avatar_png
          -P ${CMAKE_SOURCE_DIR}/cmake/embed.cmake
  DEPENDS ${AVATAR_PNG} ${CMAKE_SOURCE_DIR}/cmake/embed.cmake)

add_library(imgui_implot STATIC
  ${IMGUI_DIR}/imgui.cpp
  ${IMGUI_DIR}/imgui_draw.cpp
  ${IMGUI_DIR}/imgui_tables.cpp
  ${IMGUI_DIR}/imgui_widgets.cpp
  ${IMGUI_DIR}/backends/imgui_impl_opengl2.cpp
  ${IMPLOT_DIR}/implot.cpp
  ${IMPLOT_DIR}/implot_items.cpp)
target_include_directories(imgui_implot PUBLIC ${IMGUI_DIR} ${IMGUI_DIR}/backends ${IMPLOT_DIR})
# 32-bit vertex indices. The OpenGL2 backend cannot split a large mesh, so with
# 16 bits a plot with more than about 6500 markers was drawn with wrong vertices.
target_compile_definitions(imgui_implot PUBLIC ImDrawIdx=ImU32)
if(WVT_COCOA)
  # <OpenGL/gl.h> from the OpenGL framework.
  target_link_libraries(imgui_implot PUBLIC "-framework OpenGL")
elseif(APPLE)
  # Make the OpenGL2 backend pick up XQuartz's <GL/gl.h>-compatible prototypes.
  target_include_directories(imgui_implot PRIVATE ${PLATFORM_INCLUDES})
else()
  # The OpenGL2 backend needs <GL/gl.h>; the imported target carries its include path.
  target_link_libraries(imgui_implot PUBLIC OpenGL::GL)
endif()

# The operating system layer (src/common/os.h): every target that uses a file,
# a folder, the time or the console links it.
add_library(wvt_os STATIC src/common/os.cpp)
target_include_directories(wvt_os PUBLIC src)
target_compile_options(wvt_os PRIVATE ${WVT_WARNINGS})
if(WIN32)
  # Winsock and GetAdaptersAddresses (src/net/zmq_wire.cpp, src/device/sdr_zmq.cpp)
  # for every program that links wvt_os.
  target_link_libraries(wvt_os PUBLIC ws2_32 iphlpapi)
endif()

add_executable(wvt
  src/app/main.cpp
  src/app/cli.cpp
  src/app/app.cpp
  src/dsp/engine.cpp
  src/dsp/dsp.cpp
  src/io/iq_file.cpp src/io/bluefile.cpp
  ${WVT_WINDOW_SRC}
  src/app/platform_gl.cpp
  src/app/sw_renderer.cpp
  src/common/ui_util.cpp
  src/app/app_live.cpp
  src/app/config.cpp
  src/common/paths.cpp
  src/app/app_siggen.cpp
  src/app/app_chain.cpp
  src/device/live.cpp
  src/device/live_signals.cpp
  src/net/zmq_wire.cpp
  src/net/stream_tcp.cpp
  src/net/zmq_pub.cpp
  src/net/zmq_format.cpp
  src/net/zmq_format_proto.cpp
  src/net/protobuf_wire.cpp
  src/net/proto_schema.cpp
  src/io/recorder.cpp
  src/device/sdr_device.cpp
  src/device/sdr_sim.cpp
  src/device/sdr_siggen.cpp
  src/siggen/siggen.cpp
  src/siggen/siggen_out.cpp
  src/common/json.cpp
  src/audio/audio_dsp.cpp
  src/audio/audio_engine.cpp
  src/audio/audio_out.cpp
  src/io/wav_writer.cpp
  src/app/app_audio.cpp
  src/common/log.cpp
  src/dsp/extract.cpp
  src/dsp/suppress.cpp
  src/dsp/suppress_scan.cpp
  src/app/app_export.cpp
  src/app/app_menu.cpp
  src/app/app_snapshot.cpp
  src/app/app_session.cpp
  src/io/session.cpp
  src/io/snapshot.cpp
  src/dsp/measure.cpp
  src/app/app_measure.cpp
  src/dsp/analysis.cpp
  src/dsp/analysis_json.cpp
  src/dsp/detect.cpp
  src/dsp/identify.cpp
  src/dsp/identify_known.cpp
  src/dsp/identify_scan.cpp
  src/dsp/live_detect.cpp
  src/io/sigmf_annotate.cpp
  src/app/app_analysis.cpp
  src/app/app_suppress.cpp
  src/app/app_identify.cpp
  src/app/file_dialog.cpp
  ${FONT_CPP}
  ${AVATAR_CPP} ${ICON_CPP})
target_include_directories(wvt PRIVATE src third_party/stb ${PLATFORM_INCLUDES})
target_link_libraries(wvt PRIVATE imgui_implot ${PLATFORM_LIBS} Threads::Threads)
target_compile_options(wvt PRIVATE ${WVT_WARNINGS})
if(WIN32)
  # The manifest (UTF-8 code page, DPI awareness, long paths) and the version
  # information. MSVC: no second manifest from the linker.
  target_sources(wvt PRIVATE src/app/wvt.rc)
  if(MSVC)
    target_link_options(wvt PRIVATE /MANIFEST:NO)
  endif()
endif()

# Native open / save / folder dialogs through Native File Dialog
# (third_party/nativefiledialog, with the changes in its WVT_PATCHES.md):
# the Cocoa panels on macOS, and on Linux the zenity program, so nothing is
# needed at build time. Without it, or without zenity at run time, the Browse
# buttons are disabled and paths are typed as before.
option(WVT_WITH_NFD "Build the native file dialogs (Native File Dialog)" ON)
if(WVT_WITH_NFD)
  set(NFD_DIR ${CMAKE_SOURCE_DIR}/third_party/nativefiledialog/src)
  if(WIN32)
    # wvt's own Windows back end (third_party/nativefiledialog/WVT_PATCHES.md): the COM dialogs.
    add_library(nfd STATIC ${NFD_DIR}/nfd_common.c ${NFD_DIR}/nfd_win.cpp)
    target_link_libraries(nfd PUBLIC ole32 uuid shell32)
    set(_nfd_what "Windows dialogs")
  elseif(APPLE)
    enable_language(OBJC)
    # Upstream uses setAllowedFileTypes:, deprecated since macOS 12.
    add_library(nfd STATIC ${NFD_DIR}/nfd_common.c ${NFD_DIR}/nfd_cocoa.m)
    target_compile_options(nfd PRIVATE -Wno-deprecated-declarations)
    target_link_libraries(nfd PUBLIC "-framework AppKit")
    if(NOT WVT_COCOA)
      # Only the XQuartz build: bring the Cocoa panel in front of the X11 window.
      target_sources(wvt PRIVATE src/app/file_dialog_mac.m)
      target_compile_definitions(wvt PRIVATE WVT_XQUARTZ_DIALOGS)
    endif()
    set(_nfd_what "Cocoa")
  else()
    add_library(nfd STATIC ${NFD_DIR}/nfd_common.c ${NFD_DIR}/nfd_zenity.c)
    set(_nfd_what "zenity, found at run time")
  endif()
  # SYSTEM: the folder is named src/, which .clang-tidy's header filter would check.
  target_include_directories(nfd SYSTEM PUBLIC ${NFD_DIR}/include)
  target_link_libraries(wvt PRIVATE nfd)
  target_compile_definitions(wvt PRIVATE WVT_HAVE_NFD)
  message(STATUS "wvt: native file dialogs enabled (${_nfd_what})")
else()
  message(STATUS "wvt: native file dialogs disabled (WVT_WITH_NFD=OFF)")
endif()

# The git commit and version tag for the About window and the log file
# header (issue #61). Read at every build, not only at configure time.
set(BUILD_INFO_CPP ${CMAKE_BINARY_DIR}/build_info.cpp)
add_custom_target(wvt_build_info
  COMMAND ${CMAKE_COMMAND} -DSRC=${CMAKE_SOURCE_DIR} -DOUT=${BUILD_INFO_CPP} -P ${CMAKE_SOURCE_DIR}/cmake/build_info.cmake
  BYPRODUCTS ${BUILD_INFO_CPP}
  VERBATIM)
target_sources(wvt PRIVATE ${BUILD_INFO_CPP})
add_dependencies(wvt wvt_build_info)

# ---------------------------------------------------------------------------
# Optional SDR backends. AUTO uses a library if it is found, ON requires it.
# ---------------------------------------------------------------------------
set(WVT_WITH_RTLSDR AUTO CACHE STRING "Build the RTL-SDR backend (AUTO, ON, OFF)")
set(WVT_WITH_UHD AUTO CACHE STRING "Build the UHD (USRP B200/B205) backend (AUTO, ON, OFF)")
set_property(CACHE WVT_WITH_RTLSDR PROPERTY STRINGS AUTO ON OFF)
set_property(CACHE WVT_WITH_UHD PROPERTY STRINGS AUTO ON OFF)
find_package(PkgConfig QUIET)

# Windows has no rpath: a DLL must be in the folder of the program (or on PATH).
# wvt_copy_dll copies one next to wvt after each build, and the install rules
# (below) put each one in the ZIP package. WVT_RUNTIME_DLLS keeps the list.
set(WVT_RUNTIME_DLLS "")
function(wvt_copy_dll dll)
  if(NOT WIN32 OR NOT EXISTS "${dll}")
    return()
  endif()
  add_custom_command(TARGET wvt POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different "${dll}" "$<TARGET_FILE_DIR:wvt>"
    VERBATIM)
  set(WVT_RUNTIME_DLLS ${WVT_RUNTIME_DLLS} "${dll}" PARENT_SCOPE)
endfunction()

if(NOT WVT_WITH_RTLSDR STREQUAL "OFF")
  # Not pkg-config on Windows (vcpkg has it): it gives no DLL path, and the
  # branch below finds rtlsdr.dll and libusb-1.0.dll for the install.
  if(PKG_CONFIG_FOUND AND NOT WIN32)
    pkg_check_modules(RTLSDR IMPORTED_TARGET librtlsdr)
  endif()
  if(RTLSDR_FOUND)
    add_library(wvt_rtlsdr INTERFACE IMPORTED)
    target_link_libraries(wvt_rtlsdr INTERFACE PkgConfig::RTLSDR)
  elseif(WIN32)
    # Windows has no pkg-config file for librtlsdr. Give the folder of a
    # librtlsdr build (include/rtl-sdr.h, lib/rtlsdr.lib, bin/rtlsdr.dll) with
    # -DRTLSDR_DIR=... or $RTLSDR_DIR, or install it with vcpkg.
    set(RTLSDR_DIR "" CACHE PATH "librtlsdr folder on Windows (with include/, lib/ and bin/)")
    # vcpkg: its release folder first. With a multi-config generator (Visual
    # Studio) the vcpkg toolchain puts its debug/ folders first in the search
    # path, and the debug rtlsdr.dll needs the debug C runtime (ucrtbased.dll),
    # which only computers with Visual Studio have.
    set(_rtl_hints "${RTLSDR_DIR}" "$ENV{RTLSDR_DIR}")
    if(DEFINED VCPKG_INSTALLED_DIR AND DEFINED VCPKG_TARGET_TRIPLET)
      list(APPEND _rtl_hints "${VCPKG_INSTALLED_DIR}/${VCPKG_TARGET_TRIPLET}")
    endif()
    find_path(RTLSDR_INCLUDE_DIR rtl-sdr.h HINTS ${_rtl_hints} PATH_SUFFIXES include NO_DEFAULT_PATH)
    find_path(RTLSDR_INCLUDE_DIR rtl-sdr.h PATH_SUFFIXES include)
    find_library(RTLSDR_LIBRARY NAMES rtlsdr librtlsdr HINTS ${_rtl_hints} PATH_SUFFIXES lib x64 NO_DEFAULT_PATH)
    find_library(RTLSDR_LIBRARY NAMES rtlsdr librtlsdr PATH_SUFFIXES lib x64)
    if(RTLSDR_INCLUDE_DIR AND RTLSDR_LIBRARY)
      add_library(wvt_rtlsdr INTERFACE IMPORTED)
      target_include_directories(wvt_rtlsdr INTERFACE "${RTLSDR_INCLUDE_DIR}")
      target_link_libraries(wvt_rtlsdr INTERFACE "${RTLSDR_LIBRARY}")
      get_filename_component(_rtl_root "${RTLSDR_LIBRARY}" DIRECTORY)
      get_filename_component(_rtl_root "${_rtl_root}" DIRECTORY)
      find_file(RTLSDR_DLL NAMES rtlsdr.dll librtlsdr.dll HINTS "${_rtl_root}" PATH_SUFFIXES bin x64 lib NO_DEFAULT_PATH)
      wvt_copy_dll("${RTLSDR_DLL}")
      # rtlsdr.dll needs libusb-1.0.dll (and with some builds pthreadVC2.dll).
      foreach(_dep libusb-1.0 pthreadVC2 pthreadVC3)
        find_file(_dep_dll_${_dep} NAMES ${_dep}.dll HINTS "${_rtl_root}" PATH_SUFFIXES bin x64 lib NO_DEFAULT_PATH)
        wvt_copy_dll("${_dep_dll_${_dep}}")
      endforeach()
      set(RTLSDR_FOUND TRUE)
      set(RTLSDR_VERSION "from ${RTLSDR_LIBRARY}")
    endif()
  endif()
  if(RTLSDR_FOUND)
    target_sources(wvt PRIVATE src/device/sdr_rtlsdr.cpp)
    target_link_libraries(wvt PRIVATE wvt_rtlsdr)
    target_compile_definitions(wvt PRIVATE WVT_HAVE_RTLSDR)
    # rtlsdr_set_bias_tee() only exists in librtlsdr 0.6.0+ builds from 2018 on.
    include(CheckSymbolExists)
    # Link through the imported target: raw LDFLAGS end up before the test
    # object on the link line, and the linker then drops the library.
    # wvt_rtlsdr is an IMPORTED target: check_symbol_exists links only imported targets.
    set(CMAKE_REQUIRED_LIBRARIES wvt_rtlsdr)
    check_symbol_exists(rtlsdr_set_bias_tee "rtl-sdr.h" WVT_RTLSDR_HAS_BIAS_TEE)
    unset(CMAKE_REQUIRED_LIBRARIES)
    if(WVT_RTLSDR_HAS_BIAS_TEE)
      target_compile_definitions(wvt PRIVATE WVT_RTLSDR_HAS_BIAS_TEE)
    endif()
    message(STATUS "wvt: RTL-SDR support enabled (librtlsdr ${RTLSDR_VERSION})")
  elseif(WVT_WITH_RTLSDR STREQUAL "ON")
    message(FATAL_ERROR "WVT_WITH_RTLSDR=ON but librtlsdr was not found (install librtlsdr-dev / librtlsdr; on Windows set -DRTLSDR_DIR=...)")
  else()
    message(STATUS "wvt: RTL-SDR support disabled (librtlsdr not found)")
  endif()
endif()

if(NOT WVT_WITH_UHD STREQUAL "OFF")
  # wvt uses UHD's C API (uhd.h), so Boost headers are not needed.
  if(PKG_CONFIG_FOUND)
    pkg_check_modules(UHDPC IMPORTED_TARGET uhd)
  endif()
  if(UHDPC_FOUND)
    target_link_libraries(wvt PRIVATE PkgConfig::UHDPC)
    set(WVT_UHD_OK TRUE)
    set(WVT_UHD_VERSION ${UHDPC_VERSION})
  else()
    find_package(UHD QUIET)
    if(UHD_FOUND)
      target_include_directories(wvt PRIVATE ${UHD_INCLUDE_DIRS})
      target_link_libraries(wvt PRIVATE ${UHD_LIBRARIES})
      set(WVT_UHD_OK TRUE)
      set(WVT_UHD_VERSION ${UHD_VERSION})
      # Windows: the UHD installer puts uhd.dll and libusb-1.0.dll in <UHD>/bin.
      if(WIN32)
        list(GET UHD_LIBRARIES 0 _uhd_lib)
        get_filename_component(_uhd_root "${_uhd_lib}" DIRECTORY)
        get_filename_component(_uhd_root "${_uhd_root}" DIRECTORY)
        foreach(_n uhd libusb-1.0)
          if(EXISTS "${_uhd_root}/bin/${_n}.dll")
            wvt_copy_dll("${_uhd_root}/bin/${_n}.dll")
          endif()
        endforeach()
      endif()
    endif()
  endif()
  if(WVT_UHD_OK)
    target_sources(wvt PRIVATE src/device/sdr_uhd.cpp)
    target_compile_definitions(wvt PRIVATE WVT_HAVE_UHD)
    message(STATUS "wvt: UHD support enabled (UHD ${WVT_UHD_VERSION})")
  elseif(WVT_WITH_UHD STREQUAL "ON")
    message(FATAL_ERROR "WVT_WITH_UHD=ON but UHD was not found (install libuhd-dev / uhd; on Windows set -DUHD_DIR=<UHD>/lib/cmake/uhd)")
  else()
    message(STATUS "wvt: UHD support disabled (UHD not found)")
  endif()
endif()

# ---------------------------------------------------------------------------
# Optional Signal Hound BB60 backend (issue #2) through bb_api from the Signal
# Hound SDK. The SDK has no pkg-config file and ships the library versioned in
# per-platform folders (Linux x86-64 and aarch64 .so, macOS arm64 .dylib), so
# search the SDK folder for the header and a library for this CPU. The SDK
# folder is the first of SIGNALHOUND_SDK_DIR, $SIGNALHOUND_SDK_DIR,
# third_party/signal_hound_sdk and ~/signal_hound_sdk (the last two only when
# they hold device_apis/bb_series/include/bb_api.h). The library is copied into the build folder under its runtime name, and wvt
# finds it there through its rpath. WVT_BB_SIM builds the backend against a
# simulated device instead (tools/bb_sim), for CI and tests.
# ---------------------------------------------------------------------------
set(WVT_WITH_BB AUTO CACHE STRING "Build the Signal Hound BB60 backend (AUTO, ON, OFF)")
set_property(CACHE WVT_WITH_BB PROPERTY STRINGS AUTO ON OFF)
set(SIGNALHOUND_SDK_DIR "" CACHE PATH "Signal Hound SDK folder (or a prefix with include/ and lib/)")
option(WVT_BB_SIM "Build the BB60 backend against a simulated device (no SDK, no hardware)" OFF)
set(WVT_BB_OK FALSE)
set(WVT_BB_WHY "")
if(WVT_BB_SIM)
  add_library(bb_api_sim STATIC tools/bb_sim/bb_api_sim.cpp)
  target_include_directories(bb_api_sim PUBLIC tools/bb_sim)
  target_compile_options(bb_api_sim PRIVATE ${WVT_WARNINGS})
  set(WVT_BB_TARGET bb_api_sim)
  set(WVT_BB_OK TRUE)
  set(WVT_BB_WHAT "simulated device, tools/bb_sim")
elseif(WVT_WITH_BB STREQUAL "OFF")
  set(WVT_BB_WHY "WVT_WITH_BB=OFF")
else()
  set(_bb_sdk "${SIGNALHOUND_SDK_DIR}")
  if(NOT _bb_sdk)
    set(_bb_sdk "$ENV{SIGNALHOUND_SDK_DIR}")
  endif()
  foreach(_d "${CMAKE_SOURCE_DIR}/third_party/signal_hound_sdk" "$ENV{HOME}/signal_hound_sdk")
    if(NOT _bb_sdk AND EXISTS "${_d}/device_apis/bb_series/include/bb_api.h")
      set(_bb_sdk "${_d}")
    endif()
  endforeach()
  find_path(BB_API_INCLUDE_DIR bb_api.h
    HINTS ${_bb_sdk}
    PATH_SUFFIXES include device_apis/bb_series/include bb_series/include)
  # Windows: the SDK has an import library and a DLL for each Visual Studio
  # version (device_apis/bb_series/lib/win/vs2019/x64/bb_api.lib and .dll).
  find_library(BB_API_LIBRARY NAMES bb_api HINTS ${_bb_sdk} PATH_SUFFIXES lib lib64
    device_apis/bb_series/lib/win/vs2019/x64 device_apis/bb_series/lib/win/vs2022/x64
    bb_series/lib/win/vs2019/x64 lib/win/vs2019/x64)
  if(CMAKE_OSX_ARCHITECTURES)
    set(_bb_cpu "${CMAKE_OSX_ARCHITECTURES}")
  else()
    set(_bb_cpu "${CMAKE_SYSTEM_PROCESSOR}")
  endif()
  if(NOT BB_API_LIBRARY AND _bb_sdk)
    if(APPLE)
      if(_bb_cpu MATCHES "arm64")
        file(GLOB_RECURSE _bb_libs "${_bb_sdk}/libbb_api*.dylib")
      else()
        set(WVT_BB_WHY "the macOS bb_api is arm64 only; configure with -DCMAKE_OSX_ARCHITECTURES=arm64 (this build is ${_bb_cpu})")
      endif()
    else()
      file(GLOB_RECURSE _bb_libs "${_bb_sdk}/libbb_api.so.*")
      set(_bb_keep "")
      foreach(_lib IN LISTS _bb_libs)
        string(TOLOWER "${_lib}" _l)
        # Ubuntu 14.04 has the old version 3 API.
        if(_l MATCHES "14\\.04" OR IS_SYMLINK "${_lib}")
          continue()
        endif()
        if((_l MATCHES "aarch64|arm64") STREQUAL (_bb_cpu MATCHES "aarch64|arm64"))
          list(APPEND _bb_keep "${_lib}")
        endif()
      endforeach()
      set(_bb_libs ${_bb_keep})
    endif()
    # The newest version: sort by the version suffix.
    set(_bb_best "")
    set(_bb_best_ver "0")
    foreach(_lib IN LISTS _bb_libs)
      string(REGEX MATCH "[0-9]+\\.[0-9]+\\.[0-9]+" _ver "${_lib}")
      if(_ver VERSION_GREATER _bb_best_ver)
        set(_bb_best "${_lib}")
        set(_bb_best_ver "${_ver}")
      endif()
    endforeach()
    if(_bb_best)
      set(BB_API_LIBRARY "${_bb_best}" CACHE FILEPATH "bb_api library" FORCE)
    endif()
  endif()
  if(WIN32 AND BB_API_INCLUDE_DIR AND BB_API_LIBRARY)
    # Link the import library by its path; copy bb_api.dll (and the FTDI
    # ftd2xx.dll beside it, when the SDK has one) next to wvt.exe.
    add_library(bb_api INTERFACE)
    target_include_directories(bb_api INTERFACE "${BB_API_INCLUDE_DIR}")
    target_link_libraries(bb_api INTERFACE "${BB_API_LIBRARY}")
    get_filename_component(_bb_src_dir "${BB_API_LIBRARY}" DIRECTORY)
    foreach(_n bb_api ftd2xx)
      if(EXISTS "${_bb_src_dir}/${_n}.dll")
        wvt_copy_dll("${_bb_src_dir}/${_n}.dll")
      endif()
    endforeach()
    set(WVT_BB_TARGET bb_api)
    set(WVT_BB_OK TRUE)
    set(WVT_BB_WHAT "bb_api, ${BB_API_LIBRARY}")
  elseif(BB_API_INCLUDE_DIR AND BB_API_LIBRARY)
    # Copy the library under the name the runtime loader looks for.
    set(_bb_dir "${CMAKE_BINARY_DIR}/bb_api")
    file(MAKE_DIRECTORY "${_bb_dir}")
    get_filename_component(_bb_src_dir "${BB_API_LIBRARY}" DIRECTORY)
    string(REGEX MATCH "[0-9]+\\.[0-9]+\\.[0-9]+" _ver "${BB_API_LIBRARY}")
    string(REGEX MATCH "^[0-9]+" _major "${_ver}")
    if(APPLE)
      # The dylib's install name is a bare "libbb_api.5.dylib"; give the copy an
      # @rpath name so wvt finds it next to the build.
      set(_bb_lib "${_bb_dir}/libbb_api.${_major}.dylib")
      configure_file("${BB_API_LIBRARY}" "${_bb_lib}" COPYONLY)
      execute_process(COMMAND install_name_tool -id "@rpath/libbb_api.${_major}.dylib" "${_bb_lib}" RESULT_VARIABLE _r)
      execute_process(COMMAND codesign --force --sign - "${_bb_lib}" OUTPUT_QUIET ERROR_QUIET)
      file(CREATE_LINK "libbb_api.${_major}.dylib" "${_bb_dir}/libbb_api.dylib" SYMBOLIC)
    else()
      set(_bb_lib "${_bb_dir}/libbb_api.so.${_ver}")
      configure_file("${BB_API_LIBRARY}" "${_bb_lib}" COPYONLY)
      foreach(_n libbb_api.so.${_major} libbb_api.so)
        file(CREATE_LINK "libbb_api.so.${_ver}" "${_bb_dir}/${_n}" SYMBOLIC)
      endforeach()
    endif()
    # Linked with -L/-l, not as an imported library by its path: CMake would put
    # the absolute path of build/bb_api into wvt's rpath (issue #121). wvt finds
    # it through a relative rpath instead, so the build folder can move.
    add_library(bb_api INTERFACE)
    target_include_directories(bb_api INTERFACE "${BB_API_INCLUDE_DIR}")
    target_link_libraries(bb_api INTERFACE "-L${_bb_dir}" -lbb_api)
    if(APPLE)
      set(_bb_rpath "@loader_path/bb_api")
    else()
      set(_bb_rpath "\$ORIGIN/bb_api")
      # Lets the linker find libftd2xx, which libbb_api needs; not stored in wvt.
      target_link_options(bb_api INTERFACE "LINKER:-rpath-link,${_bb_dir}")
    endif()
    # The x86-64 Linux library needs FTDI's libftd2xx, which the SDK ships next to it.
    # libbb_api has no RUNPATH of its own, and a RUNPATH on wvt applies only to wvt's
    # own NEEDED entries, so wvt gets an old-style RPATH, which the loader also uses for
    # libbb_api's libftd2xx. wvt must not list libftd2xx itself: it has its own copy of
    # libusb and exports the libusb_* functions, so ahead of the system libusb it takes
    # over librtlsdr's and UHD's libusb calls, and they crash.
    if(EXISTS "${_bb_src_dir}/libftd2xx.so")
      configure_file("${_bb_src_dir}/libftd2xx.so" "${_bb_dir}/libftd2xx.so" COPYONLY)
      target_link_options(wvt PRIVATE "LINKER:--disable-new-dtags")
    endif()
    set(WVT_BB_TARGET bb_api)
    set(WVT_BB_OK TRUE)
    set(WVT_BB_WHAT "bb_api ${_ver}, ${BB_API_LIBRARY}")
    set_property(TARGET wvt APPEND PROPERTY BUILD_RPATH "${_bb_rpath}")
  elseif(NOT WVT_BB_WHY)
    set(WVT_BB_WHY "bb_api not found; download the Signal Hound SDK and set -DSIGNALHOUND_SDK_DIR=...")
  endif()
endif()
if(WVT_BB_OK)
  target_sources(wvt PRIVATE src/device/sdr_bb60.cpp)
  target_link_libraries(wvt PRIVATE ${WVT_BB_TARGET})
  target_compile_definitions(wvt PRIVATE WVT_HAVE_BB)
  message(STATUS "wvt: Signal Hound BB60 support enabled (${WVT_BB_WHAT})")
elseif(WVT_WITH_BB STREQUAL "ON")
  message(FATAL_ERROR "WVT_WITH_BB=ON but the BB60 backend cannot be built: ${WVT_BB_WHY}")
else()
  message(STATUS "wvt: Signal Hound BB60 support disabled (${WVT_BB_WHY})")
endif()

# ---------------------------------------------------------------------------
# Optional Epiq Solutions Sidekiq backend (issue #4) through libsidekiq from
# the Sidekiq SDK, which is for Linux only. The SDK has no pkg-config file:
# its bin/sidekiq-config gives the include folder and the static link flags,
# which are kept in their order (the static libraries need it). The SDK is the
# first of SIDEKIQ_SDK_DIR, $SIDEKIQ_SDK_DIR, ~/sidekiq_sdk_current and the
# newest third_party/sidekiq_sdk/sidekiq_sdk_v* folder. An SDK without
# sidekiq-config is linked from its lib/ folder. WVT_SKIQ_SIM builds the
# backend against a simulated card instead (tools/skiq_sim), for CI and tests.
# ---------------------------------------------------------------------------
set(WVT_WITH_SKIQ AUTO CACHE STRING "Build the Epiq Sidekiq backend (AUTO, ON, OFF)")
set_property(CACHE WVT_WITH_SKIQ PROPERTY STRINGS AUTO ON OFF)
set(SIDEKIQ_SDK_DIR "" CACHE PATH "Sidekiq SDK folder (the one with bin/sidekiq-config and sidekiq_core/)")
option(WVT_SKIQ_SIM "Build the Sidekiq backend against a simulated card (no SDK, no hardware)" OFF)
set(WVT_SKIQ_MIN_VERSION 4.14.0)  # skiq_write_ref_clock_select
set(WVT_SKIQ_OK FALSE)
set(WVT_SKIQ_WHY "")
if(WVT_SKIQ_SIM AND WIN32)
  # The simulator copies the Linux SDK header (syslog.h, packed GCC structs).
  set(WVT_SKIQ_WHY "WVT_SKIQ_SIM is for Linux and macOS; the Sidekiq SDK is for Linux only")
elseif(WVT_SKIQ_SIM)
  add_library(skiq_api_sim STATIC tools/skiq_sim/skiq_api_sim.cpp)
  target_include_directories(skiq_api_sim PUBLIC tools/skiq_sim)
  target_compile_options(skiq_api_sim PRIVATE ${WVT_WARNINGS})
  set(WVT_SKIQ_TARGET skiq_api_sim)
  set(WVT_SKIQ_OK TRUE)
  set(WVT_SKIQ_WHAT "simulated card, tools/skiq_sim")
elseif(WVT_WITH_SKIQ STREQUAL "OFF")
  set(WVT_SKIQ_WHY "WVT_WITH_SKIQ=OFF")
elseif(NOT CMAKE_SYSTEM_NAME STREQUAL "Linux")
  set(WVT_SKIQ_WHY "the Sidekiq SDK is for Linux only")
else()
  set(_skiq_dirs "${SIDEKIQ_SDK_DIR}" "$ENV{SIDEKIQ_SDK_DIR}" "$ENV{HOME}/sidekiq_sdk_current")
  file(GLOB _skiq_local "${CMAKE_SOURCE_DIR}/third_party/sidekiq_sdk/sidekiq_sdk_v*")
  set(_skiq_newest "")
  set(_skiq_newest_ver "0")
  foreach(_d IN LISTS _skiq_local)
    string(REGEX MATCH "[0-9]+\\.[0-9]+\\.[0-9]+$" _v "${_d}")
    if(IS_DIRECTORY "${_d}" AND _v AND _v VERSION_GREATER _skiq_newest_ver)
      set(_skiq_newest "${_d}")
      set(_skiq_newest_ver "${_v}")
    endif()
  endforeach()
  list(APPEND _skiq_dirs "${_skiq_newest}")
  set(_skiq_dir "")
  foreach(_d IN LISTS _skiq_dirs)
    if(_d AND EXISTS "${_d}/sidekiq_core/inc/sidekiq_api.h")
      set(_skiq_dir "${_d}")
      break()
    endif()
  endforeach()
  # The SDK's name for this CPU's build (one SDK holds several).
  if(CMAKE_SYSTEM_PROCESSOR MATCHES "aarch64|arm64")
    set(_skiq_cfg aarch64)
  else()
    set(_skiq_cfg x86_64.gcc)
  endif()
  set(_skiq_inc "")
  set(_skiq_libs "")
  set(_skiq_ver "")
  if(NOT _skiq_dir)
    set(WVT_SKIQ_WHY "Sidekiq SDK not found; get it from Epiq Solutions and set -DSIDEKIQ_SDK_DIR=...")
  elseif(EXISTS "${_skiq_dir}/bin/sidekiq-config")
    set(_skiq_config ${CMAKE_COMMAND} -E env SIDEKIQ_CONFIG_BUILD_CONFIG=${_skiq_cfg} "${_skiq_dir}/bin/sidekiq-config")
    foreach(_q version cflags libs-static)
      execute_process(COMMAND ${_skiq_config} --${_q} OUTPUT_VARIABLE _out ERROR_VARIABLE _err RESULT_VARIABLE _r
        OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_STRIP_TRAILING_WHITESPACE)
      if(_r)
        set(WVT_SKIQ_WHY "${_skiq_dir}/bin/sidekiq-config --${_q} failed: ${_err}")
        break()
      endif()
      set(_skiq_${_q} "${_out}")
    endforeach()
    if(NOT WVT_SKIQ_WHY)
      set(_skiq_ver "${_skiq_version}")
      separate_arguments(_skiq_cflags UNIX_COMMAND "${_skiq_cflags}")
      foreach(_f IN LISTS _skiq_cflags)
        if(_f MATCHES "^-I(.+)")
          list(APPEND _skiq_inc "${CMAKE_MATCH_1}")
        endif()
      endforeach()
      separate_arguments(_skiq_libs UNIX_COMMAND "${_skiq_libs-static}")
      # It comes after wvt's own link options and would turn the RPATH that the BB60
      # backend needs into a RUNPATH. The Sidekiq rpaths work in either form.
      list(REMOVE_ITEM _skiq_libs "-Wl,--enable-new-dtags")
    endif()
  else()
    # The link flags of SDK 4.26.0's share/sidekiq/sidekiq-config/<build>.conf.
    set(_skiq_inc "${_skiq_dir}/sidekiq_core/inc")
    set(_skiq_support "${_skiq_dir}/lib/support/${_skiq_cfg}/usr/lib/epiq")
    set(_skiq_a "${_skiq_dir}/lib/libsidekiq__${_skiq_cfg}.a")
    file(STRINGS "${_skiq_inc}/sidekiq_api.h" _vl REGEX "#define LIBSIDEKIQ_VERSION_(MAJOR|MINOR|PATCH) ")
    string(REGEX REPLACE ".*MAJOR ([0-9]+).*MINOR ([0-9]+).*PATCH ([0-9]+).*" "\\1.\\2.\\3" _skiq_ver "${_vl}")
    if(EXISTS "${_skiq_a}")
      set(_skiq_libs -L${_skiq_support} -Wl,-rpath,${_skiq_support} -Wl,-rpath,/usr/lib/epiq "${_skiq_a}"
        -lusb-1.0 -lglib-2.0 -ltirpc -lpthread -lrt -lm -lstdc++ -ldl)
    else()
      set(WVT_SKIQ_WHY "${_skiq_a} not found (no Sidekiq library for ${CMAKE_SYSTEM_PROCESSOR} in ${_skiq_dir})")
    endif()
  endif()
  # The SDK's support folder has its own libusb 1.0.20, glib and tirpc. Its -L and rpath apply to
  # the full link, so librtlsdr and UHD then get libusb 1.0.20, which has no libusb_dev_mem_alloc
  # (1.0.21+). The system libraries are used instead when they are installed.
  if(_skiq_libs AND PKG_CONFIG_FOUND)
    pkg_check_modules(SKIQ_DEPS QUIET IMPORTED_TARGET libusb-1.0 glib-2.0 libtirpc)
  endif()
  if(_skiq_libs AND SKIQ_DEPS_FOUND)
    set(_skiq_keep "")
    foreach(_f IN LISTS _skiq_libs)
      if(NOT _f MATCHES "/lib/support/|/usr/lib/epiq" AND NOT _f MATCHES "^-l(usb-1\\.0|glib-2\\.0|tirpc)$")
        list(APPEND _skiq_keep "${_f}")
      endif()
    endforeach()
    set(_skiq_libs ${_skiq_keep} PkgConfig::SKIQ_DEPS)
  elseif(_skiq_libs AND (RTLSDR_FOUND OR WVT_UHD_OK))
    message(WARNING "wvt: Sidekiq links the SDK's libusb 1.0.20, which librtlsdr and UHD cannot use. "
      "Install libusb-1.0-0-dev, libglib2.0-dev and libtirpc-dev, or set WVT_WITH_SKIQ=OFF.")
  endif()
  if(_skiq_libs AND _skiq_ver VERSION_LESS WVT_SKIQ_MIN_VERSION)
    set(WVT_SKIQ_WHY "Sidekiq SDK ${_skiq_ver} in ${_skiq_dir} is older than ${WVT_SKIQ_MIN_VERSION}")
  elseif(_skiq_libs AND NOT WVT_SKIQ_WHY)
    add_library(sidekiq INTERFACE IMPORTED)
    # Link items that start with "-" go to the linker unchanged and in order.
    set_target_properties(sidekiq PROPERTIES INTERFACE_INCLUDE_DIRECTORIES "${_skiq_inc}"
      INTERFACE_LINK_LIBRARIES "${_skiq_libs}")
    set(WVT_SKIQ_TARGET sidekiq)
    set(WVT_SKIQ_OK TRUE)
    set(WVT_SKIQ_WHAT "SDK ${_skiq_ver}, ${_skiq_dir}")
  endif()
endif()
if(WVT_SKIQ_OK)
  target_sources(wvt PRIVATE src/device/sdr_skiq.cpp)
  target_link_libraries(wvt PRIVATE ${WVT_SKIQ_TARGET})
  target_compile_definitions(wvt PRIVATE WVT_HAVE_SKIQ)
  message(STATUS "wvt: Sidekiq support enabled (${WVT_SKIQ_WHAT})")
elseif(WVT_WITH_SKIQ STREQUAL "ON")
  message(FATAL_ERROR "WVT_WITH_SKIQ=ON but the Sidekiq backend cannot be built: ${WVT_SKIQ_WHY}")
else()
  message(STATUS "wvt: Sidekiq support disabled (${WVT_SKIQ_WHY})")
endif()

# ---------------------------------------------------------------------------
# Optional ZMQ streaming over UDP (issue #96). The stream uses the RADIO and
# DISH sockets, which are in the draft API of libzmq. Most packages of libzmq
# (Homebrew, Debian, Fedora) are built without the draft API, so:
#  1. a system libzmq is used if it has the draft API (zmq_join);
#  2. else libzmq is built from WVT_ZMQ_SOURCE_DIR (an extracted release);
#  3. else the libzmq release is downloaded and its SHA-256 checked.
# libzmq is then a static library with only the draft API added: no CURVE,
# no WebSocket, no TLS. AUTO disables ZMQ if all three fail (for example a
# build without a network); ON stops with an error.
# ---------------------------------------------------------------------------
set(WVT_WITH_ZMQ AUTO CACHE STRING "Build ZMQ streaming over UDP (AUTO, ON, OFF)")
set_property(CACHE WVT_WITH_ZMQ PROPERTY STRINGS AUTO ON OFF)
set(WVT_ZMQ_SOURCE_DIR "" CACHE PATH "Extracted libzmq 4.3.x source to build (empty: use the system libzmq or download)")
set(WVT_ZMQ_VERSION 4.3.5)
set(WVT_ZMQ_URL "https://github.com/zeromq/libzmq/releases/download/v${WVT_ZMQ_VERSION}/zeromq-${WVT_ZMQ_VERSION}.tar.gz")
set(WVT_ZMQ_SHA256 6653ef5910f17954861fe72332e68b03ca6e4d9c7160eb3a8de5a5a913bfab43)
set(WVT_ZMQ_OK FALSE)
set(WVT_ZMQ_WHY "")
if(NOT WVT_WITH_ZMQ STREQUAL "OFF")
  # wvt_zmq is the target that wvt and the checks link to get libzmq.
  add_library(wvt_zmq INTERFACE)

  # 1. A system libzmq with the draft API. Not on Windows: there step 1b uses
  # the CMake package, which gives CMake the DLL to copy next to the programs
  # (pkg-config gives only the link flags).
  if(PKG_CONFIG_FOUND AND NOT WVT_ZMQ_SOURCE_DIR AND NOT WIN32)
    pkg_check_modules(ZMQPC QUIET IMPORTED_TARGET libzmq)
  endif()
  if(ZMQPC_FOUND)
    include(CheckCXXSourceCompiles)
    set(CMAKE_REQUIRED_LIBRARIES PkgConfig::ZMQPC)
    set(CMAKE_REQUIRED_DEFINITIONS -DZMQ_BUILD_DRAFT_API)
    check_cxx_source_compiles("
      #include <zmq.h>
      int main() { void* s = zmq_socket(nullptr, ZMQ_DISH); return zmq_join(s, \"wvt\"); }"
      WVT_SYSTEM_ZMQ_HAS_DRAFTS)
    unset(CMAKE_REQUIRED_LIBRARIES)
    unset(CMAKE_REQUIRED_DEFINITIONS)
    if(WVT_SYSTEM_ZMQ_HAS_DRAFTS)
      target_link_libraries(wvt_zmq INTERFACE PkgConfig::ZMQPC)
      target_compile_definitions(wvt_zmq INTERFACE ZMQ_BUILD_DRAFT_API)
      set(WVT_ZMQ_OK TRUE)
      set(WVT_ZMQ_WHAT "system libzmq ${ZMQPC_VERSION} with the draft API")
    else()
      message(STATUS "wvt: the system libzmq ${ZMQPC_VERSION} has no draft API (RADIO/DISH); building libzmq ${WVT_ZMQ_VERSION}")
    endif()
  endif()
  # 1b. Windows has no pkg-config: the CMake package of libzmq, for example
  # from vcpkg with "zeromq[draft]" (vcpkg.json). The check links zmq_join,
  # so a libzmq without the draft API is not used.
  if(NOT WVT_ZMQ_OK AND WIN32 AND NOT WVT_ZMQ_SOURCE_DIR)
    find_package(ZeroMQ CONFIG QUIET)
    set(_zmq_pkg "")
    foreach(_t libzmq-static libzmq)
      if(NOT _zmq_pkg AND TARGET ${_t})
        set(_zmq_pkg ${_t})
      endif()
    endforeach()
    if(_zmq_pkg)
      include(CheckCXXSourceCompiles)
      set(CMAKE_REQUIRED_LIBRARIES ${_zmq_pkg})
      set(CMAKE_REQUIRED_DEFINITIONS -DZMQ_BUILD_DRAFT_API)
      check_cxx_source_compiles("
        #include <zmq.h>
        int main() { void* s = zmq_socket(nullptr, ZMQ_DISH); return zmq_join(s, \"wvt\"); }"
        WVT_PACKAGE_ZMQ_HAS_DRAFTS)
      unset(CMAKE_REQUIRED_LIBRARIES)
      unset(CMAKE_REQUIRED_DEFINITIONS)
      if(WVT_PACKAGE_ZMQ_HAS_DRAFTS)
        target_link_libraries(wvt_zmq INTERFACE ${_zmq_pkg})
        target_compile_definitions(wvt_zmq INTERFACE ZMQ_BUILD_DRAFT_API)
        set(WVT_ZMQ_OK TRUE)
        set(WVT_ZMQ_WHAT "libzmq ${ZeroMQ_VERSION} (CMake package ${_zmq_pkg}) with the draft API")
      else()
        message(STATUS "wvt: the libzmq package has no draft API (RADIO/DISH); building libzmq ${WVT_ZMQ_VERSION}")
      endif()
    endif()
  endif()

  # 2. and 3. Build libzmq from a source folder, or from the downloaded release
  if(NOT WVT_ZMQ_OK)
    set(_zmq_src "${WVT_ZMQ_SOURCE_DIR}")
    if(NOT _zmq_src)
      set(_zmq_tgz "${CMAKE_BINARY_DIR}/_deps/zeromq-${WVT_ZMQ_VERSION}.tar.gz")
      set(_zmq_src "${CMAKE_BINARY_DIR}/_deps/zeromq-${WVT_ZMQ_VERSION}")
      if(NOT EXISTS "${_zmq_src}/CMakeLists.txt")
        set(_zmq_hash "")
        if(EXISTS "${_zmq_tgz}")
          file(SHA256 "${_zmq_tgz}" _zmq_hash)
        endif()
        if(NOT _zmq_hash STREQUAL WVT_ZMQ_SHA256)
          message(STATUS "wvt: downloading ${WVT_ZMQ_URL}")
          file(DOWNLOAD "${WVT_ZMQ_URL}" "${_zmq_tgz}" STATUS _zmq_status TIMEOUT 120 INACTIVITY_TIMEOUT 30)
          list(GET _zmq_status 0 _zmq_code)
          if(_zmq_code EQUAL 0)
            file(SHA256 "${_zmq_tgz}" _zmq_hash)
          else()
            list(GET _zmq_status 1 _zmq_msg)
            file(REMOVE "${_zmq_tgz}")
            set(WVT_ZMQ_WHY "the download of libzmq failed (${_zmq_msg}); set WVT_ZMQ_SOURCE_DIR to an extracted libzmq ${WVT_ZMQ_VERSION}")
          endif()
        endif()
        if(EXISTS "${_zmq_tgz}" AND NOT WVT_ZMQ_WHY)
          if(_zmq_hash STREQUAL WVT_ZMQ_SHA256)
            file(ARCHIVE_EXTRACT INPUT "${_zmq_tgz}" DESTINATION "${CMAKE_BINARY_DIR}/_deps")
          else()
            file(REMOVE "${_zmq_tgz}")
            set(WVT_ZMQ_WHY "the downloaded libzmq has the wrong SHA-256 (${_zmq_hash})")
          endif()
        endif()
      endif()
    endif()
    if(NOT WVT_ZMQ_WHY AND NOT EXISTS "${_zmq_src}/CMakeLists.txt")
      set(WVT_ZMQ_WHY "no libzmq source in ${_zmq_src}")
    endif()
    if(NOT WVT_ZMQ_WHY)
      # Only the static library with the draft API. Normal variables set the
      # options of libzmq (policy CMP0077), so the user's cache does not change.
      set(CMAKE_POLICY_DEFAULT_CMP0077 NEW)
      set(CMAKE_POLICY_VERSION_MINIMUM 3.5)  # libzmq asks for CMake 2.8.12; CMake 4 removed that
      set(ENABLE_DRAFTS ON)
      set(BUILD_SHARED OFF)
      set(BUILD_STATIC ON)
      set(BUILD_TESTS OFF)
      set(WITH_DOCS OFF)
      set(WITH_PERF_TOOL OFF)
      set(ENABLE_CPACK OFF)
      set(ENABLE_CURVE OFF)
      set(WITH_LIBSODIUM OFF)
      set(ENABLE_WS OFF)
      set(WITH_TLS OFF)
      set(WITH_NSS OFF)
      set(WITH_LIBBSD OFF)
      set(ENABLE_PRECOMPILED OFF)
      set(LIBZMQ_PEDANTIC OFF)
      set(LIBZMQ_WERROR OFF)
      add_subdirectory("${_zmq_src}" "${CMAKE_BINARY_DIR}/_deps/libzmq-build" EXCLUDE_FROM_ALL)
      unset(CMAKE_POLICY_VERSION_MINIMUM)
      # libzmq-static exports ZMQ_STATIC and ZMQ_BUILD_DRAFT_API.
      target_link_libraries(wvt_zmq INTERFACE libzmq-static)
      set(WVT_ZMQ_OK TRUE)
      if(WVT_ZMQ_SOURCE_DIR)
        set(WVT_ZMQ_WHAT "libzmq from ${WVT_ZMQ_SOURCE_DIR}, static, draft API")
      else()
        set(WVT_ZMQ_WHAT "libzmq ${WVT_ZMQ_VERSION}, static, draft API, built here")
      endif()
    endif()
  endif()
endif()
# The stream device: the built-in format on TCP in every build (issue #157).
target_sources(wvt PRIVATE src/device/sdr_zmq.cpp)
target_compile_definitions(wvt PRIVATE WVT_HAVE_STREAM_DEVICE)
if(WVT_ZMQ_OK)
  target_link_libraries(wvt PRIVATE wvt_zmq)
  target_compile_definitions(wvt PRIVATE WVT_HAVE_ZMQ)
  message(STATUS "wvt: ZMQ streaming enabled (${WVT_ZMQ_WHAT})")
elseif(WVT_WITH_ZMQ STREQUAL "ON")
  message(FATAL_ERROR "WVT_WITH_ZMQ=ON but libzmq cannot be used: ${WVT_ZMQ_WHY}")
elseif(WVT_WITH_ZMQ STREQUAL "OFF")
  message(STATUS "wvt: ZMQ streaming disabled (WVT_WITH_ZMQ=OFF)")
else()
  message(STATUS "wvt: ZMQ streaming disabled (${WVT_ZMQ_WHY})")
endif()

# ---------------------------------------------------------------------------
# Optional field names from .proto files for the Protobuf ZMQ formats (issue
# #118). wvt reads Protobuf messages without libprotobuf; with it, a format
# file can name a .proto file and use its field names. ON (the default)
# requires libprotobuf; AUTO uses it if CMake finds it; OFF does not look.
# ---------------------------------------------------------------------------
set(WVT_WITH_PROTOBUF ON CACHE STRING "Read .proto files for the field names of the ZMQ Protobuf formats (ON, AUTO, OFF)")
set_property(CACHE WVT_WITH_PROTOBUF PROPERTY STRINGS ON AUTO OFF)
add_library(wvt_protobuf INTERFACE)
set(WVT_PROTOBUF_OK FALSE)
if(NOT WVT_WITH_PROTOBUF STREQUAL "OFF")
  # The CMake package of libprotobuf (3.22 and later, with abseil), else the
  # FindProtobuf module of CMake (older packages, such as Ubuntu 24.04).
  find_package(Protobuf CONFIG QUIET)
  if(NOT Protobuf_FOUND)
    find_package(Protobuf MODULE QUIET)
  endif()
  # The .proto parser (compiler/importer.h) is in libprotobuf, but some
  # packages put its headers apart (Debian and Ubuntu: libprotoc-dev).
  if(Protobuf_FOUND AND TARGET protobuf::libprotobuf)
    get_target_property(_pb_inc protobuf::libprotobuf INTERFACE_INCLUDE_DIRECTORIES)
    find_path(WVT_PROTOBUF_IMPORTER_DIR google/protobuf/compiler/importer.h HINTS ${_pb_inc} ${Protobuf_INCLUDE_DIRS})
    if(NOT WVT_PROTOBUF_IMPORTER_DIR)
      set(Protobuf_FOUND FALSE)
      set(_pb_why "libprotobuf ${Protobuf_VERSION} has no google/protobuf/compiler/importer.h (install libprotoc-dev)")
    endif()
  else()
    set(_pb_why "libprotobuf not found (install libprotobuf-dev and libprotoc-dev, or protobuf)")
  endif()
  if(Protobuf_FOUND)
    target_include_directories(wvt_protobuf INTERFACE ${WVT_PROTOBUF_IMPORTER_DIR})
    target_link_libraries(wvt_protobuf INTERFACE protobuf::libprotobuf)
    target_compile_definitions(wvt_protobuf INTERFACE WVT_HAVE_PROTOBUF)
    # With ASan, the abseil and protobuf headers change the layout of their
    # types (for example the hash tables in DescriptorPool), but the installed
    # library is built without ASan: the first lookup then crashes. The file
    # that includes them is built without ASan (UBSan stays); the decoder of
    # the messages does not use libprotobuf and keeps ASan.
    if(WVT_SANITIZE STREQUAL "address")
      set_source_files_properties(src/net/proto_schema.cpp PROPERTIES COMPILE_OPTIONS -fno-sanitize=address)
    endif()
    set(WVT_PROTOBUF_OK TRUE)
    message(STATUS "wvt: .proto field names for the ZMQ Protobuf formats enabled (libprotobuf ${Protobuf_VERSION})")
  elseif(WVT_WITH_PROTOBUF STREQUAL "ON")
    message(FATAL_ERROR "WVT_WITH_PROTOBUF=ON (the default) but ${_pb_why}. "
                        "To build without .proto field names, use -DWVT_WITH_PROTOBUF=OFF or AUTO")
  else()
    message(STATUS "wvt: .proto field names disabled (${_pb_why})")
  endif()
else()
  message(STATUS "wvt: .proto field names disabled (WVT_WITH_PROTOBUF=OFF)")
endif()
target_link_libraries(wvt PRIVATE wvt_protobuf)

# ---------------------------------------------------------------------------
# Optional NVIDIA GPU acceleration (issue #3). AUTO builds the CUDA backend
# when the CUDA toolkit (12.0 or later, with cuFFT) is found, ON requires it.
# A CUDA build still runs on computers without a GPU: wvt checks at start.
# Override the GPU targets with -DCMAKE_CUDA_ARCHITECTURES=...
# ---------------------------------------------------------------------------
set(WVT_WITH_CUDA AUTO CACHE STRING "Build the CUDA GPU backend (AUTO, ON, OFF)")
set_property(CACHE WVT_WITH_CUDA PROPERTY STRINGS AUTO ON OFF)
option(WVT_CUDA_STATIC "Link the CUDA runtime and cuFFT statically (runs with only the NVIDIA driver)" ON)
if(DEFINED CMAKE_CUDA_ARCHITECTURES)
  set(WVT_CUDA_ARCHS_GIVEN TRUE)
endif()
set(WVT_CUDA_OK FALSE)
set(WVT_CUDA_WHY "")
if(WVT_WITH_CUDA STREQUAL "OFF")
  set(WVT_CUDA_WHY "WVT_WITH_CUDA=OFF")
elseif(APPLE)
  set(WVT_CUDA_WHY "CUDA is not available on macOS")
elseif(WIN32 AND NOT MSVC)
  set(WVT_CUDA_WHY "on Windows, nvcc needs the MSVC compiler (not MinGW)")
elseif(CMAKE_VERSION VERSION_LESS 3.18)
  set(WVT_CUDA_WHY "needs CMake 3.18 or later")
else()
  include(CheckLanguage)
  check_language(CUDA)
  if(NOT CMAKE_CUDA_COMPILER)
    set(WVT_CUDA_WHY "CUDA toolkit (nvcc) not found")
  else()
    enable_language(CUDA)
    find_package(CUDAToolkit)
    if(CMAKE_CUDA_COMPILER_VERSION VERSION_LESS 12.0)
      set(WVT_CUDA_WHY "CUDA ${CMAKE_CUDA_COMPILER_VERSION} is older than 12.0")
    elseif(NOT TARGET CUDA::cufft)
      set(WVT_CUDA_WHY "cuFFT not found")
    else()
      set(WVT_CUDA_OK TRUE)
    endif()
  endif()
endif()

# ---------------------------------------------------------------------------
# Optional Apple GPU acceleration (issue #21): Metal and MPSGraph, macOS only.
# The kernels compile at run time, so Xcode is not needed. The GPU path needs
# macOS 14 at run time; older systems use the CPU.
# ---------------------------------------------------------------------------
set(WVT_WITH_METAL AUTO CACHE STRING "Build the Metal GPU backend on macOS (AUTO, ON, OFF)")
set_property(CACHE WVT_WITH_METAL PROPERTY STRINGS AUTO ON OFF)
set(WVT_METAL_OK FALSE)
if(WVT_WITH_METAL STREQUAL "OFF")
  set(WVT_METAL_WHY "WVT_WITH_METAL=OFF")
elseif(NOT APPLE)
  set(WVT_METAL_WHY "Metal is macOS only")
else()
  include(CheckLanguage)
  check_language(OBJCXX)
  find_library(WVT_METAL_FW Metal)
  find_library(WVT_MPSGRAPH_FW MetalPerformanceShadersGraph)
  if(NOT CMAKE_OBJCXX_COMPILER)
    set(WVT_METAL_WHY "no Objective-C++ compiler")
  elseif(NOT WVT_METAL_FW OR NOT WVT_MPSGRAPH_FW)
    set(WVT_METAL_WHY "Metal or MetalPerformanceShadersGraph framework not found")
  else()
    enable_language(OBJCXX)
    set(WVT_METAL_OK TRUE)
  endif()
endif()

add_library(wvt_gpu STATIC src/gpu/gpu_common.cpp)
target_include_directories(wvt_gpu PUBLIC src)
target_compile_options(wvt_gpu PRIVATE "$<$<COMPILE_LANGUAGE:CXX>:${WVT_WARNINGS}>")
if(WVT_CUDA_OK)
  target_sources(wvt_gpu PRIVATE src/gpu/gpu_cuda.cu)
  if(NOT WVT_CUDA_ARCHS_GIVEN)
    # Desktop RTX 20xx to 40xx and data-center A100 / H100, plus PTX for newer GPUs.
    set(WVT_ARCHS 75-real 80-real 86-real 89-real 90)
    if(CMAKE_CUDA_COMPILER_VERSION VERSION_GREATER_EQUAL 12.8)
      set(WVT_ARCHS 75-real 80-real 86-real 89-real 90-real 120)  # RTX 50xx
    endif()
    set_target_properties(wvt_gpu PROPERTIES CUDA_ARCHITECTURES "${WVT_ARCHS}")
  endif()
  get_target_property(WVT_ARCHS_USED wvt_gpu CUDA_ARCHITECTURES)
  if(NOT CMAKE_CUDA20_STANDARD_COMPILE_OPTION)
    # CMake before 3.25 (Ubuntu 22.04 has 3.22) does not know nvcc's C++20 flag.
    set(CMAKE_CUDA20_STANDARD_COMPILE_OPTION "-std=c++20")
    set(CMAKE_CUDA20_EXTENSION_COMPILE_OPTION "-std=c++20")
  endif()
  set_target_properties(wvt_gpu PROPERTIES CUDA_STANDARD 20 CUDA_STANDARD_REQUIRED ON)
  if(WVT_CUDA_STATIC)
    target_link_libraries(wvt_gpu PUBLIC CUDA::cudart_static CUDA::cufft_static)
    # Static cuFFT has relocatable device code: the library needs a device-link step.
    set_target_properties(wvt_gpu PROPERTIES CUDA_SEPARABLE_COMPILATION ON CUDA_RESOLVE_DEVICE_SYMBOLS ON)
    set(WVT_CUDA_LINK static)
  else()
    target_link_libraries(wvt_gpu PUBLIC CUDA::cudart CUDA::cufft)
    set(WVT_CUDA_LINK shared)
  endif()
  message(STATUS "wvt: CUDA support enabled (CUDA ${CMAKE_CUDA_COMPILER_VERSION}, archs ${WVT_ARCHS_USED}, ${WVT_CUDA_LINK} cuFFT)")
elseif(WVT_METAL_OK)
  target_sources(wvt_gpu PRIVATE src/gpu/gpu_metal.mm)
  set_target_properties(wvt_gpu PROPERTIES OBJCXX_STANDARD 20 OBJCXX_STANDARD_REQUIRED ON)
  target_compile_options(wvt_gpu PRIVATE "$<$<COMPILE_LANGUAGE:OBJCXX>:-fobjc-arc;${WVT_WARNINGS}>")
  target_link_libraries(wvt_gpu PUBLIC "-framework Foundation" "-framework Metal" "-framework MetalPerformanceShaders"
                        "-framework MetalPerformanceShadersGraph")
  message(STATUS "wvt: Metal support enabled (MPSGraph FFT; the GPU path needs macOS 14 at run time)")
else()
  target_sources(wvt_gpu PRIVATE src/gpu/gpu_stub.cpp)
endif()
if(NOT WVT_CUDA_OK)
  if(WVT_WITH_CUDA STREQUAL "ON")
    message(FATAL_ERROR "WVT_WITH_CUDA=ON but CUDA cannot be built: ${WVT_CUDA_WHY}")
  endif()
  message(STATUS "wvt: CUDA support disabled (${WVT_CUDA_WHY})")
endif()
if(NOT WVT_METAL_OK AND APPLE)
  if(WVT_WITH_METAL STREQUAL "ON")
    message(FATAL_ERROR "WVT_WITH_METAL=ON but Metal cannot be built: ${WVT_METAL_WHY}")
  endif()
  message(STATUS "wvt: Metal support disabled (${WVT_METAL_WHY})")
elseif(WVT_WITH_METAL STREQUAL "ON" AND NOT APPLE)
  message(FATAL_ERROR "WVT_WITH_METAL=ON but ${WVT_METAL_WHY}")
endif()
target_link_libraries(wvt PRIVATE wvt_gpu)

# ---------------------------------------------------------------------------
# Audio output through the bundled miniaudio. It needs no extra packages:
# Linux backends (PipeWire, PulseAudio, ALSA) load at run time; macOS links
# CoreAudio. OFF builds without playback (WAV export still works).
# ---------------------------------------------------------------------------
set(WVT_WITH_AUDIO AUTO CACHE STRING "Build audio playback with miniaudio (AUTO, ON, OFF)")
set_property(CACHE WVT_WITH_AUDIO PROPERTY STRINGS AUTO ON OFF)
if(NOT WVT_WITH_AUDIO STREQUAL "OFF")
  set(MINIAUDIO_DIR ${CMAKE_SOURCE_DIR}/third_party/miniaudio)
  set(WVT_MA_DEFS MA_NO_DECODING MA_NO_ENCODING MA_NO_GENERATION MA_NO_RESOURCE_MANAGER MA_NO_NODE_GRAPH MA_NO_ENGINE)
  add_library(miniaudio STATIC src/audio/miniaudio_impl.c)
  target_include_directories(miniaudio PUBLIC ${MINIAUDIO_DIR})
  if(MSVC)
    target_compile_options(miniaudio PRIVATE /w)
  else()
    target_compile_options(miniaudio PRIVATE -w)
  endif()
  if(WIN32)
    # WASAPI, DirectSound and WinMM load at run time; nothing to link.
    target_link_libraries(miniaudio PUBLIC Threads::Threads)
  elseif(APPLE)
    # Link the frameworks directly instead of loading them at run time.
    list(APPEND WVT_MA_DEFS MA_NO_RUNTIME_LINKING)
    target_link_libraries(miniaudio PUBLIC "-framework CoreFoundation" "-framework CoreAudio" "-framework AudioToolbox")
  else()
    target_link_libraries(miniaudio PUBLIC ${CMAKE_DL_LIBS} m Threads::Threads)
  endif()
  target_compile_definitions(miniaudio PUBLIC ${WVT_MA_DEFS})
  target_link_libraries(wvt PRIVATE miniaudio)
  target_compile_definitions(wvt PRIVATE WVT_HAVE_AUDIO)
  message(STATUS "wvt: audio playback enabled (miniaudio)")
else()
  message(STATUS "wvt: audio playback disabled (WVT_WITH_AUDIO=OFF)")
endif()

# Synthetic test-signal generator
add_executable(iqgen tools/iqgen.cpp)
target_compile_options(iqgen PRIVATE ${WVT_WARNINGS})
# The Windows manifest for iqgen too: UTF-8 paths in its arguments.
if(WIN32)
  target_sources(iqgen PRIVATE src/app/wvt.rc)
  if(MSVC)
    target_link_options(iqgen PRIVATE /MANIFEST:NO)
  endif()
endif()

# Signal generator self-test (DSP and file output; no device needed)
add_executable(siggen_check tools/siggen_check.cpp src/siggen/siggen.cpp src/siggen/siggen_out.cpp src/common/json.cpp src/io/recorder.cpp
  src/io/sigmf_annotate.cpp
  src/device/sdr_device.cpp src/device/sdr_sim.cpp src/device/sdr_siggen.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/dsp/dsp.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(siggen_check PRIVATE src)
target_link_libraries(siggen_check PRIVATE imgui_implot Threads::Threads)
target_compile_options(siggen_check PRIVATE ${WVT_WARNINGS})

# Audio demodulator self-test (no sound device needed)
add_executable(audio_check tools/audio_check.cpp src/audio/audio_dsp.cpp src/io/wav_writer.cpp src/io/recorder.cpp
  src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/dsp/dsp.cpp src/common/log.cpp)
target_include_directories(audio_check PRIVATE src)
target_link_libraries(audio_check PRIVATE Threads::Threads)
target_compile_options(audio_check PRIVATE ${WVT_WARNINGS})

# Logger self-test (levels, argument parsing, log file, threads)
add_executable(log_check tools/log_check.cpp src/common/log.cpp)
target_include_directories(log_check PRIVATE src)
target_link_libraries(log_check PRIVATE Threads::Threads)
target_compile_options(log_check PRIVATE ${WVT_WARNINGS})

# Time segment self-test (segment rules, overview on a sample range)
add_executable(segment_check tools/segment_check.cpp src/dsp/engine.cpp src/dsp/dsp.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp
  src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(segment_check PRIVATE src)
target_link_libraries(segment_check PRIVATE wvt_gpu imgui_implot Threads::Threads)
target_compile_options(segment_check PRIVATE ${WVT_WARNINGS})

# Region export self-test (copies, band filter, metadata, checks, cancel)
add_executable(extract_check tools/extract_check.cpp src/dsp/extract.cpp src/dsp/suppress.cpp src/io/sigmf_annotate.cpp src/io/recorder.cpp src/dsp/engine.cpp src/dsp/dsp.cpp
  src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(extract_check PRIVATE src)
target_link_libraries(extract_check PRIVATE wvt_gpu imgui_implot Threads::Threads)
target_compile_options(extract_check PRIVATE ${WVT_WARNINGS})

# GPU self-test and benchmark (CPU times; GPU vs CPU once a GPU backend exists)
add_executable(gpu_check tools/gpu_check.cpp src/dsp/engine.cpp src/dsp/dsp.cpp src/dsp/analysis.cpp src/dsp/detect.cpp src/dsp/identify.cpp src/dsp/identify_known.cpp src/io/iq_file.cpp src/io/bluefile.cpp
  src/common/json.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(gpu_check PRIVATE src)
target_link_libraries(gpu_check PRIVATE wvt_gpu imgui_implot Threads::Threads)
target_compile_options(gpu_check PRIVATE ${WVT_WARNINGS})

# Plot snapshot self-test (file names, numbering, crop, PNG writer)
# Clipboard self-test (issue #72): needs an X server (Xvfb in CI); skipped without $DISPLAY.
# X11 only: it checks the X selections (CLIPBOARD, PRIMARY) with a second client.
if(NOT WIN32 AND NOT WVT_COCOA)
  add_executable(clipboard_check tools/clipboard_check.cpp ${WVT_WINDOW_SRC} src/app/platform_gl.cpp src/app/sw_renderer.cpp
    src/common/log.cpp)
  target_include_directories(clipboard_check PRIVATE src ${PLATFORM_INCLUDES})
  target_link_libraries(clipboard_check PRIVATE imgui_implot ${PLATFORM_LIBS} Threads::Threads)
  target_compile_options(clipboard_check PRIVATE ${WVT_WARNINGS})
endif()

# Session file self-test (issue #76)
add_executable(session_check tools/session_check.cpp src/io/session.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/io/recorder.cpp
  src/dsp/measure.cpp src/common/json.cpp src/common/log.cpp src/common/ui_util.cpp)
target_include_directories(session_check PRIVATE src)
target_link_libraries(session_check PRIVATE imgui_implot Threads::Threads)
target_compile_options(session_check PRIVATE ${WVT_WARNINGS})

# Point measurement self-test (issue #80)
add_executable(measure_check tools/measure_check.cpp src/dsp/measure.cpp)
target_include_directories(measure_check PRIVATE src)
target_compile_options(measure_check PRIVATE ${WVT_WARNINGS})

# The publisher and what it needs: the formats (it publishes the built-in
# format on TCP without libzmq, issue #157), for the checks that link it.
set(WVT_PUB_SOURCES src/net/zmq_wire.cpp src/net/stream_tcp.cpp src/net/zmq_pub.cpp src/net/zmq_format.cpp
  src/net/zmq_format_proto.cpp src/net/protobuf_wire.cpp src/net/proto_schema.cpp src/common/paths.cpp)

# Live signal detection self-test (issue #121)
add_executable(live_check tools/live_check.cpp src/dsp/live_detect.cpp src/dsp/detect.cpp src/dsp/dsp.cpp src/dsp/engine.cpp src/io/recorder.cpp
  src/device/live.cpp src/device/sdr_device.cpp src/device/sdr_sim.cpp src/device/sdr_siggen.cpp src/siggen/siggen.cpp
  src/siggen/siggen_out.cpp ${WVT_PUB_SOURCES}
  src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(live_check PRIVATE src)
target_link_libraries(live_check PRIVATE wvt_gpu imgui_implot Threads::Threads wvt_protobuf)
target_compile_options(live_check PRIVATE ${WVT_WARNINGS})

# Analysis self-test (issue #111): each kind of the Analysis window on known signals
add_executable(analysis_check tools/analysis_check.cpp src/dsp/analysis.cpp src/dsp/analysis_json.cpp src/dsp/detect.cpp src/dsp/identify.cpp src/dsp/identify_known.cpp src/dsp/engine.cpp src/dsp/dsp.cpp
  src/io/iq_file.cpp src/io/bluefile.cpp src/siggen/siggen.cpp src/io/recorder.cpp src/common/json.cpp
  src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(analysis_check PRIVATE src)
target_link_libraries(analysis_check PRIVATE wvt_gpu imgui_implot Threads::Threads)
target_compile_options(analysis_check PRIVATE ${WVT_WARNINGS})

# Identification self-test: the form of made-up signals at different SNRs, and the table of known signals
add_executable(identify_check tools/identify_check.cpp src/dsp/identify_scan.cpp src/dsp/identify.cpp src/dsp/identify_known.cpp src/dsp/analysis.cpp
  src/dsp/detect.cpp src/dsp/engine.cpp src/dsp/dsp.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp
  src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(identify_check PRIVATE src)
target_link_libraries(identify_check PRIVATE wvt_gpu imgui_implot Threads::Threads)
target_compile_options(identify_check PRIVATE ${WVT_WARNINGS})

# Suppression self-test (issue #161): rules, the gain mask, the STFT suppressor, the scan and the export
add_executable(suppress_check tools/suppress_check.cpp src/dsp/suppress.cpp src/dsp/suppress_scan.cpp src/dsp/extract.cpp
  src/dsp/analysis.cpp src/dsp/analysis_json.cpp src/dsp/detect.cpp src/dsp/identify.cpp src/dsp/identify_known.cpp src/dsp/engine.cpp src/dsp/dsp.cpp
  src/io/iq_file.cpp src/io/bluefile.cpp src/io/sigmf_annotate.cpp src/siggen/siggen.cpp src/io/recorder.cpp src/common/json.cpp
  src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(suppress_check PRIVATE src)
target_link_libraries(suppress_check PRIVATE wvt_gpu imgui_implot Threads::Threads)
target_compile_options(suppress_check PRIVATE ${WVT_WARNINGS})

# Configuration file self-test (issue #88)
add_executable(config_check tools/config_check.cpp src/app/config.cpp src/common/paths.cpp src/net/zmq_wire.cpp src/net/stream_tcp.cpp)
target_include_directories(config_check PRIVATE src)
target_compile_options(config_check PRIVATE ${WVT_WARNINGS})

# Operating system layer self-test (docs/design/windows-port-plan.md, Phase 1)
add_executable(os_check tools/os_check.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/log.cpp)
target_include_directories(os_check PRIVATE src)
target_link_libraries(os_check PRIVATE Threads::Threads)
target_compile_options(os_check PRIVATE ${WVT_WARNINGS})

# BLUE file self-test (issue #133): header layout, keywords, reading
add_executable(blue_check tools/blue_check.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/log.cpp)
target_include_directories(blue_check PRIVATE src)
target_link_libraries(blue_check PRIVATE wvt_os Threads::Threads)
target_compile_options(blue_check PRIVATE ${WVT_WARNINGS})

add_executable(snapshot_check tools/snapshot_check.cpp src/io/snapshot.cpp)
target_include_directories(snapshot_check PRIVATE src third_party/stb)
target_compile_options(snapshot_check PRIVATE ${WVT_WARNINGS})

# Device self-test (UHD search results, device arguments, sample rate rules)
add_executable(device_check tools/device_check.cpp src/siggen/siggen.cpp src/siggen/siggen_out.cpp src/common/json.cpp src/io/recorder.cpp
  src/device/sdr_device.cpp src/device/sdr_sim.cpp src/device/sdr_siggen.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/dsp/dsp.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(device_check PRIVATE src)
target_link_libraries(device_check PRIVATE imgui_implot Threads::Threads)
target_compile_options(device_check PRIVATE ${WVT_WARNINGS})

# BB60 backend self-test against the simulated device (only with WVT_BB_SIM)
if(WVT_BB_SIM)
  add_executable(bb_check tools/bb_check.cpp src/device/sdr_bb60.cpp src/device/live.cpp ${WVT_PUB_SOURCES} src/io/recorder.cpp src/device/sdr_device.cpp
    src/device/sdr_sim.cpp src/device/sdr_siggen.cpp src/siggen/siggen.cpp src/siggen/siggen_out.cpp src/common/json.cpp src/dsp/engine.cpp src/io/iq_file.cpp src/io/bluefile.cpp
    src/dsp/dsp.cpp src/common/ui_util.cpp src/common/log.cpp)
  target_include_directories(bb_check PRIVATE src)
  target_compile_definitions(bb_check PRIVATE WVT_HAVE_BB)
  target_link_libraries(bb_check PRIVATE bb_api_sim wvt_gpu imgui_implot Threads::Threads wvt_protobuf)
  target_compile_options(bb_check PRIVATE ${WVT_WARNINGS})
endif()

# Sidekiq self-test (issue #4): the logic without the SDK in every build, and
# the backend against the simulated card with WVT_SKIQ_SIM
add_executable(skiq_check tools/skiq_check.cpp src/device/sdr_device.cpp src/device/sdr_sim.cpp
  src/device/sdr_siggen.cpp src/siggen/siggen.cpp src/siggen/siggen_out.cpp src/common/json.cpp src/io/recorder.cpp
  src/io/iq_file.cpp src/io/bluefile.cpp src/dsp/dsp.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(skiq_check PRIVATE src)
target_link_libraries(skiq_check PRIVATE imgui_implot Threads::Threads)
target_compile_options(skiq_check PRIVATE ${WVT_WARNINGS})
if(WVT_SKIQ_SIM AND NOT WIN32)
  target_sources(skiq_check PRIVATE src/device/sdr_skiq.cpp)
  target_compile_definitions(skiq_check PRIVATE WVT_HAVE_SKIQ)
  target_link_libraries(skiq_check PRIVATE skiq_api_sim)
endif()

# ZMQ streaming self-test (issue #96): the wire format in every build; with
# ZMQ also the sockets, the publisher, and a zmq device in a live engine
add_executable(zmq_check tools/zmq_check.cpp src/net/zmq_wire.cpp src/net/stream_tcp.cpp src/net/zmq_pub.cpp src/net/zmq_format.cpp
  src/net/zmq_format_proto.cpp src/net/protobuf_wire.cpp src/net/proto_schema.cpp
  src/common/paths.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/log.cpp)
target_include_directories(zmq_check PRIVATE src)
target_compile_definitions(zmq_check PRIVATE WVT_CONFIG_EXAMPLES="${CMAKE_SOURCE_DIR}/config")
target_link_libraries(zmq_check PRIVATE Threads::Threads wvt_protobuf)
target_compile_options(zmq_check PRIVATE ${WVT_WARNINGS})
if(WVT_ZMQ_OK)
  target_sources(zmq_check PRIVATE src/device/sdr_zmq.cpp src/device/live.cpp src/io/recorder.cpp src/device/sdr_device.cpp
    src/device/sdr_sim.cpp src/device/sdr_siggen.cpp src/siggen/siggen.cpp src/siggen/siggen_out.cpp
    src/dsp/engine.cpp src/dsp/dsp.cpp src/common/ui_util.cpp)
  target_link_libraries(zmq_check PRIVATE wvt_zmq wvt_gpu imgui_implot)
  target_compile_definitions(zmq_check PRIVATE WVT_HAVE_ZMQ WVT_HAVE_STREAM_DEVICE)
endif()

# TCP stream transport self-test (issue #157): the frames, the address, and a
# server with several subscribers on the loopback. No libzmq.
add_executable(stream_check tools/stream_check.cpp src/net/stream_tcp.cpp src/net/zmq_wire.cpp src/io/iq_file.cpp
  src/io/bluefile.cpp src/common/json.cpp src/common/log.cpp)
target_include_directories(stream_check PRIVATE src)
target_link_libraries(stream_check PRIVATE Threads::Threads)
target_compile_options(stream_check PRIVATE ${WVT_WARNINGS})

# ---------------------------------------------------------------------------
# CTest (issue #53): "ctest --test-dir build --output-on-failure" runs every
# self-check. The checks need no hardware.
# ---------------------------------------------------------------------------
enable_testing()
set(WVT_CHECKS siggen_check audio_check log_check segment_check gpu_check extract_check snapshot_check device_check
  session_check measure_check config_check skiq_check zmq_check stream_check analysis_check live_check os_check blue_check
  suppress_check identify_check)
if(NOT WIN32 AND NOT WVT_COCOA)
  list(APPEND WVT_CHECKS clipboard_check)
endif()
if(WVT_BB_SIM)
  list(APPEND WVT_CHECKS bb_check)
endif()
foreach(_t IN LISTS WVT_CHECKS)
  add_test(NAME ${_t} COMMAND ${_t})
endforeach()
if(NOT WIN32 AND NOT WVT_COCOA)
  set_tests_properties(clipboard_check PROPERTIES SKIP_RETURN_CODE 77)
endif()

# The native windows of the tool panes (issue #190).
if(WVT_COCOA)
  set(_pane_os tools/pane_check_cocoa.mm)
  set_source_files_properties(${_pane_os} PROPERTIES COMPILE_OPTIONS "-fobjc-arc")
elseif(WIN32)
  set(_pane_os tools/pane_check_win32.cpp)
else()
  set(_pane_os tools/pane_check_x11.cpp)
endif()
add_executable(pane_check tools/pane_check.cpp ${_pane_os} ${WVT_WINDOW_SRC} src/app/platform_gl.cpp
  src/app/sw_renderer.cpp src/common/log.cpp ${FONT_CPP} ${ICON_CPP})
target_include_directories(pane_check PRIVATE src tools ${PLATFORM_INCLUDES})
target_compile_options(pane_check PRIVATE ${WVT_WARNINGS})
target_link_libraries(pane_check PRIVATE imgui_implot wvt_os ${PLATFORM_LIBS} Threads::Threads)
add_test(NAME pane_check COMMAND pane_check)
add_test(NAME pane_check_software COMMAND pane_check --software)
set_tests_properties(pane_check pane_check_software PROPERTIES SKIP_RETURN_CODE 77)

# Open a session and save it again through wvt itself (issue #76): in a window
# with an X server, else drawn in memory (--headless).
add_test(NAME session_roundtrip COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DNATIVE=${WVT_COCOA} -DIQGEN=$<TARGET_FILE:iqgen>
  -DDIR=${CMAKE_BINARY_DIR}/session_roundtrip -P ${CMAKE_SOURCE_DIR}/tools/session_roundtrip.cmake)
# The headless backend with no display at all (issue #135).
add_test(NAME headless_run COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DIQGEN=$<TARGET_FILE:iqgen>
  -DDIR=${CMAKE_BINARY_DIR}/headless_run -P ${CMAKE_SOURCE_DIR}/tools/headless_run.cmake)
# The Analysis window (issue #111): --analyze for each kind without a window,
# and each tab drawn in the window (with an X server, else --headless).
# BLUE files through the command line (issue #133)
add_test(NAME blue_cli COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DDIR=${CMAKE_BINARY_DIR}/blue_cli
  -P ${CMAKE_SOURCE_DIR}/tools/blue_cli.cmake)
# --suppress (issue #161): an export with the signals that the rules match suppressed.
add_test(NAME suppress_cli COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DIQGEN=$<TARGET_FILE:iqgen>
  -DDIR=${CMAKE_BINARY_DIR}/suppress_cli -P ${CMAKE_SOURCE_DIR}/tools/suppress_cli.cmake)
# --record-on-signal with the simulated receiver (issue #121)
add_test(NAME live_run COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DDIR=${CMAKE_BINARY_DIR}/live_run
  -P ${CMAKE_SOURCE_DIR}/tools/live_run.cmake)
add_test(NAME analysis_cli COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DDIR=${CMAKE_BINARY_DIR}/analysis_cli
  -DMODE=cli -P ${CMAKE_SOURCE_DIR}/tools/analysis_run.cmake)
add_test(NAME analysis_window COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DNATIVE=${WVT_COCOA} -DDIR=${CMAKE_BINARY_DIR}/analysis_window
  -DMODE=window -P ${CMAKE_SOURCE_DIR}/tools/analysis_run.cmake)
if(WIN32)
  # pane_check moves the pointer of the desktop. A window of a different test
  # above its windows takes the pointer and the focus, so these run one at a time.
  set_tests_properties(pane_check pane_check_software session_roundtrip analysis_window PROPERTIES RESOURCE_LOCK desktop)
endif()
# The configuration file (issue #88): the defaults written and shown without a file.
add_test(NAME config_write COMMAND wvt --no-log-file --no-config --write-config -)
add_test(NAME config_show COMMAND wvt --no-log-file --no-config --show-config)
# The option table: --help fails if an option name is defined twice.
add_test(NAME cli_help COMMAND wvt --no-log-file --help)
# --tx-dry-run checks the transmit limits and opens no device (issue #49).
add_test(NAME tx_dry_run COMMAND wvt --no-log-file --gen cw -c 915M -r 1M --tx-gain 10 --tx-max-gain 20
  --tx-allow 902M:928M --tx-dry-run)
add_test(NAME tx_dry_run_refused COMMAND wvt --no-log-file --gen cw -c 927.8M -r 1M --tx-allow 902M:928M --tx-dry-run)
set_tests_properties(tx_dry_run_refused PROPERTIES WILL_FAIL TRUE)
# The network stream options (issue #96): the refusals need no ZMQ, nor the
# two-program test on the loopback over TCP; over UDP it does.
add_test(NAME zmq_cli_no_tuning COMMAND wvt --no-log-file --no-config --device zmq -c 915M --no-gui --record x)
add_test(NAME zmq_cli_no_loop COMMAND wvt --no-log-file --no-config --device zmq:127.0.0.1:15999
  --publish 127.0.0.1:15999 --no-gui)
add_test(NAME zmq_cli_bad_address COMMAND wvt --no-log-file --no-config --device sim --publish 10.0.0.300 --no-gui)
set_tests_properties(zmq_cli_no_tuning PROPERTIES PASS_REGULAR_EXPRESSION "takes the frequency, rate and gain")
set_tests_properties(zmq_cli_no_loop PROPERTIES PASS_REGULAR_EXPRESSION "back to this wvt")
set_tests_properties(zmq_cli_bad_address PROPERTIES PASS_REGULAR_EXPRESSION "--publish: ")
# On TCP (issue #157) in every build; on UDP with ZMQ.
add_test(NAME zmq_cli_loopback COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt>
  -DDIR=${CMAKE_BINARY_DIR}/zmq_cli_loopback -P ${CMAKE_SOURCE_DIR}/tools/zmq_cli.cmake)
if(WVT_ZMQ_OK)
  add_test(NAME zmq_cli_loopback_udp COMMAND ${CMAKE_COMMAND} -DWVT=$<TARGET_FILE:wvt> -DSCHEME=udp://
    -DDIR=${CMAKE_BINARY_DIR}/zmq_cli_loopback_udp -P ${CMAKE_SOURCE_DIR}/tools/zmq_cli.cmake)
endif()
# These must keep up with a stream in real time. They run alone: identify_check
# uses all the processors for a minute, and then a stream loses samples.
foreach(_t zmq_cli_loopback zmq_cli_loopback_udp bb_check)
  if(TEST ${_t})
    set_tests_properties(${_t} PROPERTIES RUN_SERIAL TRUE)
  endif()
endforeach()

# ---------------------------------------------------------------------------
# libFuzzer targets for the parsers of user-supplied text (issue #53), clang
# only. Each target is built with ASan and UBSan. CTest runs each one over its
# seed inputs in tools/fuzz/corpus; to fuzz, refer to WVT_FUZZ in docs/MANUAL.md.
# ---------------------------------------------------------------------------
option(WVT_FUZZ "Build the libFuzzer targets (clang only)" OFF)
if(WVT_FUZZ)
  if(NOT CMAKE_CXX_COMPILER_ID MATCHES "Clang")
    message(FATAL_ERROR "WVT_FUZZ=ON needs clang (libFuzzer); this compiler is ${CMAKE_CXX_COMPILER_ID}")
  endif()
  set(_fuzz_flags -fsanitize=fuzzer,address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer -g)
  # name: sources beyond the target's own .cpp
  set(_fuzz_json src/common/json.cpp)
  set(_fuzz_chain src/siggen/siggen.cpp src/siggen/siggen_out.cpp src/common/json.cpp src/io/recorder.cpp src/device/sdr_device.cpp src/device/sdr_sim.cpp
    src/device/sdr_siggen.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/dsp/dsp.cpp src/common/ui_util.cpp src/common/log.cpp)
  set(_fuzz_meta src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/log.cpp)
  set(_fuzz_parse_si src/common/ui_util.cpp src/common/log.cpp)
  set(_fuzz_config src/app/config.cpp src/common/paths.cpp src/net/zmq_wire.cpp src/net/stream_tcp.cpp)
  set(_fuzz_zmq_wire src/net/zmq_wire.cpp)
  set(_fuzz_stream_tcp src/net/stream_tcp.cpp src/net/zmq_wire.cpp)
  set(_fuzz_zmq_format src/net/zmq_format.cpp src/net/stream_tcp.cpp src/net/zmq_format_proto.cpp src/net/protobuf_wire.cpp src/net/proto_schema.cpp src/net/zmq_wire.cpp src/common/paths.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp
    src/common/log.cpp)
  foreach(_f json chain meta parse_si config zmq_wire zmq_format stream_tcp)
    add_executable(fuzz_${_f} tools/fuzz/fuzz_${_f}.cpp ${_fuzz_${_f}})
    target_include_directories(fuzz_${_f} PRIVATE src tools/fuzz)
    target_compile_options(fuzz_${_f} PRIVATE ${_fuzz_flags} ${WVT_WARNINGS})
    target_link_options(fuzz_${_f} PRIVATE ${_fuzz_flags})
    target_link_libraries(fuzz_${_f} PRIVATE Threads::Threads)
    if(_f STREQUAL "chain" OR _f STREQUAL "parse_si")
      target_link_libraries(fuzz_${_f} PRIVATE imgui_implot)
    endif()
    file(GLOB _seeds "${CMAKE_SOURCE_DIR}/tools/fuzz/corpus/${_f}/*")
    add_test(NAME fuzz_${_f}_seeds COMMAND fuzz_${_f} ${_seeds})
  endforeach()
  message(STATUS "wvt: libFuzzer targets enabled (fuzz_json, fuzz_chain, fuzz_meta, fuzz_parse_si, fuzz_config, fuzz_zmq_wire, fuzz_zmq_format, fuzz_stream_tcp)")
endif()

# Every program of this project links the operating system layer.
foreach(_t wvt iqgen siggen_check audio_check log_check segment_check extract_check gpu_check clipboard_check
    session_check measure_check analysis_check identify_check suppress_check live_check config_check snapshot_check device_check bb_check skiq_check zmq_check stream_check
    os_check fuzz_json fuzz_chain fuzz_meta fuzz_parse_si fuzz_config fuzz_zmq_wire fuzz_zmq_format fuzz_stream_tcp)
  if(TARGET ${_t})
    target_link_libraries(${_t} PRIVATE wvt_os)
    # Windows has no rpath: copy the DLLs of the imported libraries (vcpkg:
    # protobuf, abseil, libzmq) next to each program after each build, so the
    # self-checks and wvt start from the build folder. Nothing to copy: no-op.
    if(WIN32 AND NOT CMAKE_VERSION VERSION_LESS 3.21)
      add_custom_command(TARGET ${_t} POST_BUILD
        COMMAND "$<IF:$<BOOL:$<TARGET_RUNTIME_DLLS:${_t}>>,${CMAKE_COMMAND};-E;copy_if_different;$<TARGET_RUNTIME_DLLS:${_t}>;$<TARGET_FILE_DIR:${_t}>,${CMAKE_COMMAND};-E;true>"
        COMMAND_EXPAND_LISTS VERBATIM)
    endif()
  endif()
endforeach()


# ---------------------------------------------------------------------------
# Install rules and the Windows ZIP package (docs/design/windows-port-plan.md,
# Phase 4). "cmake --install build --prefix <folder>" puts wvt, iqgen, the
# DLLs they need, the example configuration and the documents in <folder>.
# On Windows, "cpack --config build/CPackConfig.cmake -C Release" makes
# wvt-<version>-windows-x64.zip of the same folder.
# The examples go in examples/, not in config/: a config/ folder next to
# wvt.exe is the portable configuration folder, and wvt then does not use
# %APPDATA%\wvt (docs/MANUAL.md, "Configuration folder").
# ---------------------------------------------------------------------------
# The version of the packages: WVT_VERSION, else the last git tag (v1.1 -> 1.1),
# else 1.0.0.
set(WVT_VERSION "" CACHE STRING "The version of the packages (empty: the last git tag)")
set(_wvt_version "${WVT_VERSION}")
if(_wvt_version STREQUAL "")
  execute_process(COMMAND git describe --tags --abbrev=0 WORKING_DIRECTORY ${CMAKE_SOURCE_DIR}
    OUTPUT_VARIABLE _wvt_version OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
  string(REGEX REPLACE "^v" "" _wvt_version "${_wvt_version}")
  if(NOT _wvt_version MATCHES "^[0-9]+(\\.[0-9]+)*$")
    set(_wvt_version 1.0.0)
  endif()
endif()
if(NOT CPACK_PACKAGE_VERSION)
  set(CPACK_PACKAGE_VERSION ${_wvt_version})
endif()

if(WIN32)
  set(_wvt_bin_dir .)
  set(_wvt_doc_dir .)
  set(_wvt_examples_dir examples)
elseif(WVT_COCOA)
  # The macOS app (issue #135): "cmake --install build --prefix /Applications"
  # puts wvt.app there, and "cpack --config build/CPackConfig.cmake" makes
  # wvt-<version>-macos-<arch>.dmg. The examples and documents are in
  # Contents/Resources: not in a config/ folder next to or above the program,
  # which wvt would use as its configuration folder (it uses ~/.config/wvt).
  set(_wvt_bin_dir wvt.app/Contents/MacOS)
  set(_wvt_doc_dir wvt.app/Contents/Resources)
  set(_wvt_examples_dir wvt.app/Contents/Resources/examples)
else()
  include(GNUInstallDirs)
  set(_wvt_bin_dir ${CMAKE_INSTALL_BINDIR})
  set(_wvt_doc_dir ${CMAKE_INSTALL_DOCDIR})
  set(_wvt_examples_dir ${CMAKE_INSTALL_DOCDIR}/examples)
endif()
install(TARGETS wvt iqgen RUNTIME DESTINATION ${_wvt_bin_dir})
install(FILES README.md LICENSE DESTINATION ${_wvt_doc_dir})
# The manual and its pictures: in a package, the pictures are in manual/ next to MANUAL.md.
install(DIRECTORY assets/manual DESTINATION ${_wvt_doc_dir} FILES_MATCHING PATTERN "*.png")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${CMAKE_SOURCE_DIR}/docs/MANUAL.md)
file(READ ${CMAKE_SOURCE_DIR}/docs/MANUAL.md _wvt_manual)
string(REPLACE "](../assets/manual/" "](manual/" _wvt_manual "${_wvt_manual}")
file(WRITE ${CMAKE_BINARY_DIR}/package/MANUAL.md "${_wvt_manual}")
install(FILES ${CMAKE_BINARY_DIR}/package/MANUAL.md DESTINATION ${_wvt_doc_dir})
install(FILES config/README.md config/wvt.conf.example config/protobuf_iq.proto config/zmq_example_header.ini
  config/zmq_gnuradio_sub_cf32.ini config/zmq_protobuf_iq.ini config/zmq_raw_pull_ci16.ini config/zmq_wvt_ci16.ini
  DESTINATION ${_wvt_examples_dir})
if(WVT_COCOA)
  install(FILES THIRD_PARTY_NOTICES.md DESTINATION ${_wvt_doc_dir})
  set(WVT_BUNDLE_ID "io.github.briansays.wvt" CACHE STRING "The CFBundleIdentifier of wvt.app")
  set(WVT_MACOS_MIN 13.0)
  set(WVT_PLIST_VERSION ${_wvt_version})
  configure_file(cmake/Info.plist.in ${CMAKE_BINARY_DIR}/Info.plist @ONLY)
  add_custom_command(
    OUTPUT ${CMAKE_BINARY_DIR}/wvt.icns
    COMMAND ${CMAKE_COMMAND} -DIN=${CMAKE_SOURCE_DIR}/assets/wvt-icon.png -DOUT=${CMAKE_BINARY_DIR}/wvt.icns
            -DTMP=${CMAKE_BINARY_DIR} -P ${CMAKE_SOURCE_DIR}/cmake/make_icns.cmake
    DEPENDS ${CMAKE_SOURCE_DIR}/assets/wvt-icon.png ${CMAKE_SOURCE_DIR}/cmake/make_icns.cmake)
  add_custom_target(wvt_icns ALL DEPENDS ${CMAKE_BINARY_DIR}/wvt.icns)
  install(FILES ${CMAKE_BINARY_DIR}/Info.plist DESTINATION wvt.app/Contents)
  install(FILES ${CMAKE_BINARY_DIR}/wvt.icns DESTINATION wvt.app/Contents/Resources)
  # "-": ad-hoc signing (Apple silicon runs nothing unsigned). A "Developer ID
  # Application: ..." identity adds the hardened runtime, for notarization.
  set(WVT_CODESIGN_IDENTITY "-" CACHE STRING "The codesign identity of wvt.app (- : ad-hoc)")
  set(_bundle_dirs "")
  if(_bb_dir)
    list(APPEND _bundle_dirs ${_bb_dir})
  endif()
  install(CODE "
    set(APP \"\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/wvt.app\")
    set(EXES \"$<TARGET_FILE:wvt>;$<TARGET_FILE:iqgen>\")
    set(DIRS \"${_bundle_dirs}\")
    set(IDENTITY \"${WVT_CODESIGN_IDENTITY}\")
    include(\"${CMAKE_SOURCE_DIR}/cmake/macos_bundle.cmake\")")

  set(CPACK_GENERATOR DragNDrop)
  set(CPACK_PACKAGE_NAME wvt)
  set(CPACK_PACKAGE_VENDOR "wvt")
  set(CPACK_PACKAGE_DESCRIPTION_SUMMARY "IQ waveform visualization tool")
  set(CPACK_PACKAGE_FILE_NAME "wvt-${CPACK_PACKAGE_VERSION}-macos-${CMAKE_SYSTEM_PROCESSOR}")
  set(CPACK_DMG_VOLUME_NAME "wvt ${CPACK_PACKAGE_VERSION}")
  set(CPACK_DMG_FORMAT UDZO)
  set(CPACK_PACKAGING_INSTALL_PREFIX "/")
  include(CPack)
endif()
if(WIN32)
  # The DLLs that the SDR libraries need (wvt_copy_dll), and the DLLs of
  # imported targets (vcpkg packages: protobuf, abseil, libzmq).
  if(WVT_RUNTIME_DLLS)
    install(FILES ${WVT_RUNTIME_DLLS} DESTINATION ${_wvt_bin_dir})
  endif()
  if(NOT CMAKE_VERSION VERSION_LESS 3.21)
    install(FILES $<TARGET_RUNTIME_DLLS:wvt> DESTINATION ${_wvt_bin_dir} OPTIONAL)
  endif()
  # The Microsoft C++ runtime (MSVC): vcruntime140.dll, msvcp140.dll and the
  # others, so that wvt starts on a computer without the Visual C++ Redistributable.
  # Not the Universal C runtime (ucrtbase.dll, api-ms-win-*.dll): Windows 10
  # and later have it.
  set(CMAKE_INSTALL_SYSTEM_RUNTIME_DESTINATION ${_wvt_bin_dir})
  set(CMAKE_INSTALL_UCRT_LIBRARIES FALSE)
  include(InstallRequiredSystemLibraries)

  set(CPACK_GENERATOR ZIP)
  set(CPACK_PACKAGE_NAME wvt)
  set(CPACK_PACKAGE_VENDOR "wvt")
  set(CPACK_PACKAGE_DESCRIPTION_SUMMARY "IQ waveform visualization tool")
  if(NOT CPACK_PACKAGE_VERSION)
    set(CPACK_PACKAGE_VERSION 1.0.0)
  endif()
  if(CMAKE_SIZEOF_VOID_P EQUAL 8)
    set(CPACK_SYSTEM_NAME windows-x64)
  else()
    set(CPACK_SYSTEM_NAME windows-x86)
  endif()
  set(CPACK_PACKAGE_FILE_NAME "wvt-${CPACK_PACKAGE_VERSION}-${CPACK_SYSTEM_NAME}")
  set(CPACK_INCLUDE_TOPLEVEL_DIRECTORY ON)
  set(CPACK_RESOURCE_FILE_LICENSE "${CMAKE_SOURCE_DIR}/LICENSE")
  include(CPack)
endif()
