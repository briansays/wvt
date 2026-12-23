# WVT_WITH_RUST: build the crates in rust/ and link the finished modules in
# place of their C++ sources (rust/PORTING.md). Included at the end of the
# main CMakeLists.txt, when all targets exist.
find_program(CARGO_EXECUTABLE cargo HINTS "$ENV{HOME}/.cargo/bin")
if(NOT CARGO_EXECUTABLE)
  message(FATAL_ERROR "WVT_WITH_RUST=ON needs cargo (https://rustup.rs)")
endif()

set(_rust_dir "${CMAKE_SOURCE_DIR}/rust")
set(_rust_target_dir "${CMAKE_BINARY_DIR}/rust")
# A MinGW build on another system: the crates for Windows too.
set(_rust_target "")
if(CMAKE_CROSSCOMPILING AND MINGW)
  set(_rust_target --target x86_64-pc-windows-gnu)
  set(_rust_out "${_rust_target_dir}/x86_64-pc-windows-gnu/release")
else()
  set(_rust_out "${_rust_target_dir}/release")
endif()
if(WIN32 AND NOT MSVC)
  set(_rust_lib libwvt_rust.a)
else()
  set(_rust_lib "${CMAKE_STATIC_LIBRARY_PREFIX}wvt_rust${CMAKE_STATIC_LIBRARY_SUFFIX}")
endif()

# The radios. Rust has its own drivers for them, and the C++ side links their libraries.
option(WVT_RTLSDR_SIM "Build the RTL-SDR backend with a simulated library (needs WVT_WITH_RUST and WVT_WITH_RTLSDR=OFF)" OFF)
option(WVT_UHD_SIM "Build the USRP backend with a simulated library (needs WVT_WITH_RUST and WVT_WITH_UHD=OFF)" OFF)
set(_rust_features "")
set(_radio_libs "")
if(WVT_RTLSDR_SIM)
  if(NOT WVT_WITH_RTLSDR STREQUAL "OFF")
    message(FATAL_ERROR "WVT_RTLSDR_SIM=ON needs WVT_WITH_RTLSDR=OFF: a program cannot have both libraries")
  endif()
  add_library(rtlsdr_sim STATIC "${_rust_dir}/sim/rtlsdr_sim.cpp")
  target_include_directories(rtlsdr_sim PUBLIC "${_rust_dir}/sim")
  target_compile_options(rtlsdr_sim PRIVATE ${WVT_WARNINGS})
  target_sources(wvt PRIVATE src/device/sdr_rtlsdr.cpp)
  target_compile_definitions(wvt PRIVATE WVT_HAVE_RTLSDR WVT_RTLSDR_HAS_BIAS_TEE)
  set(_radio_libs rtlsdr_sim)
  set(_rust_rtlsdr TRUE)
elseif(RTLSDR_FOUND AND WVT_RTLSDR_HAS_BIAS_TEE)
  set(_radio_libs wvt_rtlsdr)
  set(_rust_rtlsdr TRUE)
elseif(RTLSDR_FOUND)
  message(STATUS "wvt: the RTL-SDR backend stays in C++, because this librtlsdr is older than 0.6.0")
endif()
if(_rust_rtlsdr)
  list(APPEND _rust_features rtlsdr)
endif()
if(WVT_UHD_SIM)
  if(NOT WVT_WITH_UHD STREQUAL "OFF")
    message(FATAL_ERROR "WVT_UHD_SIM=ON needs WVT_WITH_UHD=OFF: a program cannot have both libraries")
  endif()
  add_library(uhd_sim STATIC "${_rust_dir}/sim/uhd_sim.cpp")
  target_include_directories(uhd_sim PUBLIC "${_rust_dir}/sim")
  target_compile_options(uhd_sim PRIVATE ${WVT_WARNINGS})
  target_sources(wvt PRIVATE src/device/sdr_uhd.cpp)
  target_compile_definitions(wvt PRIVATE WVT_HAVE_UHD)
  list(APPEND _radio_libs uhd_sim)
  set(_rust_uhd TRUE)
elseif(WVT_UHD_OK)
  if(UHDPC_FOUND)
    set(_uhd_lib PkgConfig::UHDPC)
  else()
    set(_uhd_lib ${UHD_LIBRARIES})
  endif()
  list(APPEND _radio_libs ${_uhd_lib})
  # The simulator with the header of this UHD: its types are those that Rust declares.
  add_library(uhd_header_check OBJECT "${_rust_dir}/sim/uhd_sim.cpp")
  if(NOT UHDPC_FOUND)
    target_include_directories(uhd_header_check PRIVATE ${UHD_INCLUDE_DIRS})
  endif()
  target_link_libraries(uhd_header_check PRIVATE ${_uhd_lib})
  set(_rust_uhd TRUE)
endif()
if(_rust_uhd)
  list(APPEND _rust_features uhd)
endif()
if(WVT_BB_OK)
  list(APPEND _rust_features bb60)
  list(APPEND _radio_libs ${WVT_BB_TARGET})
endif()
if(WVT_SKIQ_OK)
  list(APPEND _rust_features skiq)
  # The part of the driver that needs the header of the SDK. Each program with radios links it:
  # the drivers are in one Rust library.
  add_library(wvt_skiq_shim STATIC "${_rust_dir}/cpp/skiq_shim.cpp")
  target_link_libraries(wvt_skiq_shim PUBLIC ${WVT_SKIQ_TARGET})
  target_compile_options(wvt_skiq_shim PRIVATE ${WVT_WARNINGS})
  list(APPEND _radio_libs wvt_skiq_shim)
endif()
list(JOIN _rust_features "," _features)

# What the Rust standard library needs from the system.
if(WIN32)
  set(_rust_system kernel32 ntdll userenv ws2_32 dbghelp advapi32)
elseif(NOT APPLE)
  set(_rust_system Threads::Threads ${CMAKE_DL_LIBS} m)
endif()
# The library with the finished modules: wvt_rust, and wvt_rust_radio with the radio drivers
# too, for the programs that open radios. The others then need no radio library.
# cargo knows what is up to date, so it runs in each build. It gives both the same name.
function(wvt_rust_library name)
  set(_lib "${_rust_target_dir}/${name}/${_rust_lib}")
  add_custom_target(${name}_build
    COMMAND "${CMAKE_COMMAND}" -E env "CARGO_TARGET_DIR=${_rust_target_dir}" WVT_RADIO_NO_LINK=1
            "${CARGO_EXECUTABLE}" build --release --locked ${_rust_target} --package wvt-ffi ${ARGN}
            --manifest-path "${_rust_dir}/Cargo.toml"
    COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${_rust_out}/${_rust_lib}" "${_lib}"
    BYPRODUCTS "${_lib}"
    WORKING_DIRECTORY "${_rust_dir}"  # its rust-toolchain.toml
    COMMENT "Building the Rust modules (${name})" USES_TERMINAL VERBATIM)
  add_library(${name} STATIC IMPORTED GLOBAL)
  set_target_properties(${name} PROPERTIES IMPORTED_LOCATION "${_lib}")
  add_dependencies(${name} ${name}_build)
endfunction()
wvt_rust_library(wvt_rust)
set_property(TARGET wvt_rust PROPERTY INTERFACE_LINK_LIBRARIES ${_rust_system})
if(_rust_features)
  wvt_rust_library(wvt_rust_radio --features "${_features}")
  add_dependencies(wvt_rust_radio_build wvt_rust_build)  # one after the other
  set_property(TARGET wvt_rust_radio PROPERTY INTERFACE_LINK_LIBRARIES ${_radio_libs} ${_rust_system})
endif()

# The modules that Rust replaces: src/<name>.cpp becomes rust/cpp/<file>.cpp.
set(_rust_modules src/common/json.cpp src/io/bluefile.cpp src/io/iq_file.cpp src/io/session.cpp src/io/sigmf_annotate.cpp
  src/net/zmq_wire.cpp src/net/stream_tcp.cpp src/net/zmq_format.cpp)
set(_rust_radios "")
if(_rust_rtlsdr)
  list(APPEND _rust_radios src/device/sdr_rtlsdr.cpp)
endif()
if(_rust_uhd)
  list(APPEND _rust_radios src/device/sdr_uhd.cpp)
endif()
if(WVT_BB_OK)
  list(APPEND _rust_radios src/device/sdr_bb60.cpp)
endif()
if(WVT_SKIQ_OK)
  list(APPEND _rust_radios src/device/sdr_skiq.cpp)
endif()
list(APPEND _rust_modules ${_rust_radios})
# Parts of zmq_format in C++ that nothing needs any more. zmq_check still tests the last two.
set(_rust_dropped src/net/zmq_format_proto.cpp src/net/protobuf_wire.cpp src/net/proto_schema.cpp)

get_property(_targets DIRECTORY PROPERTY BUILDSYSTEM_TARGETS)
foreach(_t IN LISTS _targets)
  get_target_property(_type ${_t} TYPE)
  if(NOT _type MATCHES "^(EXECUTABLE|STATIC_LIBRARY|OBJECT_LIBRARY)$")
    continue()
  endif()
  get_target_property(_sources ${_t} SOURCES)
  set(_original ${_sources})
  set(_changed FALSE)
  set(_library wvt_rust)
  foreach(_m IN LISTS _rust_modules)
    if(_m IN_LIST _sources)
      get_filename_component(_name ${_m} NAME)
      list(TRANSFORM _sources REPLACE "^${_m}$" "${_rust_dir}/cpp/${_name}")
      set(_changed TRUE)
      if(_m IN_LIST _rust_radios)
        list(APPEND _sources "${_rust_dir}/cpp/radio.cpp")
        set(_library wvt_rust_radio)
      endif()
    endif()
  endforeach()
  if("src/net/zmq_format.cpp" IN_LIST _original)
    if(_t STREQUAL "zmq_check")
      list(REMOVE_ITEM _sources src/net/zmq_format_proto.cpp)
    else()
      list(REMOVE_ITEM _sources ${_rust_dropped})
      get_target_property(_libs ${_t} LINK_LIBRARIES)
      list(REMOVE_ITEM _libs wvt_protobuf)
      set_property(TARGET ${_t} PROPERTY LINK_LIBRARIES ${_libs})
    endif()
  endif()
  if(_changed)
    list(APPEND _sources "${_rust_dir}/cpp/wvt_rust.cpp")
    if(NOT "src/common/log.cpp" IN_LIST _sources)
      list(APPEND _sources src/common/log.cpp)
    endif()
    list(REMOVE_DUPLICATES _sources)
    set_property(TARGET ${_t} PROPERTY SOURCES ${_sources})
    target_include_directories(${_t} PRIVATE "${_rust_dir}/cpp")
    target_link_libraries(${_t} PRIVATE ${_library})
    list(APPEND _rust_users ${_t})
  endif()
endforeach()
message(STATUS "wvt: Rust modules in ${_rust_users}")

# The original C++ modules against the Rust ones: the same inputs, the same results.
add_executable(parity_check "${_rust_dir}/cpp/parity_check.cpp" "${_rust_dir}/cpp/wvt_rust.cpp"
  src/common/json.cpp src/io/bluefile.cpp src/io/iq_file.cpp src/io/session.cpp src/io/sigmf_annotate.cpp src/io/recorder.cpp src/io/wav_writer.cpp src/siggen/siggen.cpp src/siggen/siggen_out.cpp
  src/device/sdr_device.cpp src/device/sdr_sim.cpp src/device/sdr_siggen.cpp src/dsp/dsp.cpp src/dsp/measure.cpp
  src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(parity_check PRIVATE src "${_rust_dir}/cpp")
target_link_libraries(parity_check PRIVATE wvt_rust wvt_os imgui_implot Threads::Threads)
target_compile_options(parity_check PRIVATE ${WVT_WARNINGS})
foreach(_g json numbers blue meta annotations session chain params samples recorder)
  add_test(NAME parity_${_g} COMMAND parity_check "${CMAKE_SOURCE_DIR}/rust/fuzz/seeds" ${_g})
endforeach()

# The signal processing: the values agree within limits, not bit for bit. It
# also times both sides (parity_dsp --bench FILE).
#
# std::sort leaves equal elements in any order, and with a threshold in the noise
# the tracks of the detection depend on it. Rust sorts are stable, so the C++
# side of the comparison gets stable sorts too.
#
# The drift of a track is rounded to a bin. On arm64, clang and gcc merge the roundings of
# its sum in another order, and C++ itself gives other groups for a track on a half. Rust
# does as clang.
if(CMAKE_SYSTEM_PROCESSOR MATCHES "^(arm64|aarch64)$")
  set(_drift "std::fma(0.7, tr.vel, 0.3 * moved)")
else()
  set(_drift "0.7 * tr.vel + 0.3 * moved")
endif()
foreach(_f detect live_detect)
  file(READ "${CMAKE_SOURCE_DIR}/src/dsp/${_f}.cpp" _text)
  string(REPLACE "std::sort(" "std::stable_sort(" _text "${_text}")
  string(REPLACE "0.7 * tr.vel + 0.3 * moved" "${_drift}" _text "${_text}")
  file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/parity/${_f}.cpp" CONTENT "${_text}" @ONLY)
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_SOURCE_DIR}/src/dsp/${_f}.cpp")
  list(APPEND _parity_stable "${CMAKE_BINARY_DIR}/parity/${_f}.cpp")
endforeach()
if(CMAKE_CXX_COMPILER_ID STREQUAL "GNU")
  set_property(SOURCE "${CMAKE_BINARY_DIR}/parity/detect.cpp" PROPERTY COMPILE_OPTIONS -ffp-contract=off)
endif()
# The second pass of the tone fit reads the frequencies of the neighbours while
# other threads refine them, so its result changes from run to run. Rust takes the
# frequencies of the first pass, and here C++ does too.
file(READ "${CMAKE_SOURCE_DIR}/src/dsp/suppress.cpp" _text)
string(REPLACE "const double dt = hop / fs;" "const double dt = hop / fs; const std::vector<SuppressTone> first = bt;" _text "${_text}")
string(REPLACE "bt[(size_t)i + 1].f" "first[(size_t)i + 1].f" _text "${_text}")
string(REPLACE "bt[(size_t)i - 1].f" "first[(size_t)i - 1].f" _text "${_text}")
# subtractTones stops at the first block that starts after the samples, but a longer block
# behind it can still reach them. Rust subtracts all of them, and here C++ does too.
string(REPLACE "it->c - it->L / 2 < s0 + n" "it->c - toneL_ / 2 < s0 + n" _text "${_text}")
string(REPLACE "std::sort(" "std::stable_sort(" _text "${_text}")
file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/parity/suppress.cpp" CONTENT "${_text}" @ONLY)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_SOURCE_DIR}/src/dsp/suppress.cpp")
list(APPEND _parity_stable "${CMAKE_BINARY_DIR}/parity/suppress.cpp")
# clang makes one rounding of a + b * c on arm64, Rust two. The bins of the tone fit are
# exactly on the edges of the cells of a shape, so the last bit decides about a peak.
file(READ "${CMAKE_SOURCE_DIR}/src/dsp/suppress_scan.cpp" _text)
file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/parity/suppress_scan.cpp" CONTENT "${_text}" @ONLY)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_SOURCE_DIR}/src/dsp/suppress_scan.cpp")
list(APPEND _parity_stable "${CMAKE_BINARY_DIR}/parity/suppress_scan.cpp")
if(NOT MSVC)
  set_source_files_properties("${CMAKE_BINARY_DIR}/parity/suppress.cpp" "${CMAKE_BINARY_DIR}/parity/suppress_scan.cpp"
    PROPERTIES COMPILE_OPTIONS -ffp-contract=off)
endif()
add_executable(parity_dsp "${_rust_dir}/cpp/parity_dsp.cpp" "${_rust_dir}/cpp/wvt_rust.cpp"
  src/audio/audio_dsp.cpp src/dsp/dsp.cpp src/dsp/engine.cpp src/dsp/measure.cpp src/dsp/analysis.cpp src/dsp/analysis_json.cpp
  src/dsp/extract.cpp src/io/recorder.cpp src/io/sigmf_annotate.cpp ${_parity_stable}
  src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(parity_dsp PRIVATE src "${_rust_dir}/cpp")
target_link_libraries(parity_dsp PRIVATE wvt_rust wvt_gpu wvt_os imgui_implot Threads::Threads)
target_compile_options(parity_dsp PRIVATE ${WVT_WARNINGS})
foreach(_g filter peak segment waterfall demod channel groups live suppress scan settings extract name analysis option raster audio)
  add_test(NAME parity_dsp_${_g} COMMAND parity_dsp ${_g})
endforeach()

# C++ leaves the order of the two noise() calls open: gcc on x86 swaps I and Q. In braces
# they go from left to right, as in Rust.
file(READ "${CMAKE_SOURCE_DIR}/src/device/sdr_sim.cpp" _text)
string(REPLACE "std::complex<float>(noise(), noise())" "std::complex<float>{noise(), noise()}" _text "${_text}")
file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/parity/sdr_sim.cpp" CONTENT "${_text}" @ONLY)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_SOURCE_DIR}/src/device/sdr_sim.cpp")

# The signal generator: texts, times and files are the same, samples within rounding.
add_executable(parity_siggen "${_rust_dir}/cpp/parity_siggen.cpp" "${_rust_dir}/cpp/wvt_rust.cpp"
  src/siggen/siggen.cpp src/siggen/siggen_out.cpp src/device/sdr_device.cpp "${CMAKE_BINARY_DIR}/parity/sdr_sim.cpp"
  src/device/sdr_siggen.cpp src/dsp/dsp.cpp src/dsp/measure.cpp src/io/recorder.cpp src/io/sigmf_annotate.cpp
  src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp src/common/ui_util.cpp src/common/log.cpp)
target_include_directories(parity_siggen PRIVATE src "${_rust_dir}/cpp")
target_link_libraries(parity_siggen PRIVATE wvt_rust wvt_os imgui_implot Threads::Threads)
target_compile_options(parity_siggen PRIVATE ${WVT_WARNINGS})
foreach(_g run load preview file text limits sim)
  add_test(NAME parity_siggen_${_g} COMMAND parity_siggen ${_g})
endforeach()

# The network: messages, addresses and format files give the same bytes and texts.
add_executable(parity_net "${_rust_dir}/cpp/parity_net.cpp" "${_rust_dir}/cpp/wvt_rust.cpp"
  src/net/zmq_wire.cpp src/net/stream_tcp.cpp src/net/zmq_format.cpp src/net/zmq_format_proto.cpp
  src/net/protobuf_wire.cpp src/net/proto_schema.cpp src/io/iq_file.cpp src/io/bluefile.cpp src/common/json.cpp
  src/common/paths.cpp src/common/ui_util.cpp
  src/common/log.cpp)
target_include_directories(parity_net PRIVATE src "${_rust_dir}/cpp")
target_link_libraries(parity_net PRIVATE wvt_rust wvt_os wvt_protobuf imgui_implot Threads::Threads)
target_compile_options(parity_net PRIVATE ${WVT_WARNINGS})
foreach(_g message address tracker frames format target decode encode)
  add_test(NAME parity_net_${_g} COMMAND parity_net "${CMAKE_SOURCE_DIR}" ${_g})
endforeach()

# The radios on simulated libraries: the same calls, texts and samples. The simulators are in
# the program itself, so they go before the libraries that wvt_rust_radio links.
if(_rust_features)
  add_executable(parity_radio "${_rust_dir}/cpp/parity_radio.cpp" "${_rust_dir}/cpp/radio.cpp" "${_rust_dir}/cpp/wvt_rust.cpp"
    ${_rust_radios} src/device/sdr_device.cpp src/device/sdr_sim.cpp src/device/sdr_siggen.cpp src/siggen/siggen.cpp
    src/siggen/siggen_out.cpp src/io/recorder.cpp src/io/sigmf_annotate.cpp src/dsp/dsp.cpp src/io/iq_file.cpp
    src/io/bluefile.cpp src/common/json.cpp src/common/ui_util.cpp src/common/log.cpp)
  target_include_directories(parity_radio PRIVATE src "${_rust_dir}/cpp")
  target_link_libraries(parity_radio PRIVATE wvt_rust_radio wvt_os imgui_implot Threads::Threads)
  target_compile_options(parity_radio PRIVATE ${WVT_WARNINGS})
  if(_rust_rtlsdr)
    target_compile_definitions(parity_radio PRIVATE WVT_HAVE_RTLSDR WVT_RTLSDR_HAS_BIAS_TEE)
    if(NOT WVT_RTLSDR_SIM)
      target_sources(parity_radio PRIVATE "${_rust_dir}/sim/rtlsdr_sim.cpp")
    endif()
    add_test(NAME parity_radio_rtlsdr COMMAND parity_radio rtlsdr)
  endif()
  if(_rust_uhd)
    target_compile_definitions(parity_radio PRIVATE WVT_HAVE_UHD)
    if(NOT WVT_UHD_SIM)
      target_sources(parity_radio PRIVATE "${_rust_dir}/sim/uhd_sim.cpp")
    endif()
    add_test(NAME parity_radio_uhd COMMAND parity_radio uhd)
  endif()
  if(WVT_BB_OK)
    target_compile_definitions(parity_radio PRIVATE WVT_HAVE_BB)
    target_sources(parity_radio PRIVATE "${_rust_dir}/sim/bb_api_log.cpp")
    target_include_directories(parity_radio BEFORE PRIVATE rust/sim/bb_sim)
    if(_bb_rpath)
      set_property(TARGET parity_radio APPEND PROPERTY BUILD_RPATH "${_bb_rpath}")
    endif()
    add_test(NAME parity_radio_bb COMMAND parity_radio bb)
  endif()
  if(WVT_SKIQ_OK)
    target_compile_definitions(parity_radio PRIVATE WVT_HAVE_SKIQ)
    target_sources(parity_radio PRIVATE "${_rust_dir}/sim/skiq_api_log.cpp")
    target_include_directories(parity_radio BEFORE PRIVATE rust/sim/skiq_sim)
    add_test(NAME parity_radio_skiq COMMAND parity_radio skiq)
  endif()
endif()

if(CMAKE_CROSSCOMPILING)
  return()  # wvt-rs has a libzmq of its own, which does not build with MinGW
endif()
# wvt-rs: the functions without a window. It passes the command-line checks of wvt, and
# gives the same texts and files; each program receives the stream of the other.
set(_cli_features "")
if(NOT APPLE AND NOT WIN32)
  find_path(WVT_ALSA_INCLUDE alsa/asoundlib.h)
  find_program(WVT_PKG_CONFIG pkg-config)
  if(NOT WVT_ALSA_INCLUDE OR NOT WVT_PKG_CONFIG)
    set(_cli_features --no-default-features)
  endif()
endif()
if(WVT_RTLSDR_SIM)
  list(APPEND _cli_features --features rtlsdr-sim)
elseif(_rust_rtlsdr AND NOT WIN32)
  list(APPEND _cli_features --features rtlsdr)
endif()
if(WVT_UHD_SIM)
  list(APPEND _cli_features --features uhd-sim)
elseif(_rust_uhd AND NOT WIN32)
  list(APPEND _cli_features --features uhd)
endif()
if(WVT_BB_SIM)
  list(APPEND _cli_features --features bb60-sim)
endif()
if(WVT_SKIQ_SIM AND WVT_SKIQ_OK)
  list(APPEND _cli_features --features skiq-sim)
endif()
set(_cli_cargo "${CMAKE_COMMAND}" -E env "CARGO_TARGET_DIR=${_rust_target_dir}" "WVT=$<TARGET_FILE:wvt>" "${CARGO_EXECUTABLE}")
set(_cli_args --release --locked --package wvt-cli --features window ${_cli_features} --manifest-path "${_rust_dir}/Cargo.toml")
add_custom_target(wvt_rs ALL
  COMMAND ${_cli_cargo} build ${_cli_args}
  COMMAND ${_cli_cargo} test ${_cli_args} --test against_cpp --no-run
  WORKING_DIRECTORY "${_rust_dir}"
  COMMENT "Building wvt-rs" USES_TERMINAL VERBATIM)
add_dependencies(wvt_rs wvt_rust_build)
set(_wvt_rs "${_rust_target_dir}/release/wvt-rs${CMAKE_EXECUTABLE_SUFFIX}")
foreach(_c "blue_cli|blue_cli" "suppress_cli|suppress_cli" "live_run|live_run" "analysis_cli|analysis_run|-DMODE=cli"
           "zmq_loopback|zmq_cli" "zmq_loopback_udp|zmq_cli|-DSCHEME=udp://")
  string(REPLACE "|" ";" _c "${_c}")
  list(POP_FRONT _c _name _script)
  add_test(NAME wvt_rs_${_name} COMMAND ${CMAKE_COMMAND} "-DWVT=${_wvt_rs}" -DIQGEN=$<TARGET_FILE:iqgen> ${_c}
    "-DDIR=${CMAKE_BINARY_DIR}/wvt_rs_${_name}" -P ${CMAKE_SOURCE_DIR}/tools/${_script}.cmake)
endforeach()
if(WVT_ZMQ_OK)
  add_test(NAME wvt_rs_against_cpp COMMAND ${_cli_cargo} test ${_cli_args} --test against_cpp
    WORKING_DIRECTORY "${_rust_dir}")
  set_tests_properties(wvt_rs_against_cpp PROPERTIES TIMEOUT 600)
endif()
