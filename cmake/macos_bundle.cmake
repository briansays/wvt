# Makes the installed wvt.app self-contained and signs it (issue #135).
# "cmake --install" and CPack run it after they copy the app (CMakeLists.txt,
# "The macOS app"). Variables:
#   APP       the installed wvt.app
#   EXES      the executables in the build folder (wvt, iqgen): their rpaths
#             find the libraries, so the search starts from them
#   DIRS      more folders to search (the BB60 library folder)
#   IDENTITY  the codesign identity: "-" (ad-hoc), or a "Developer ID
#             Application: ..." name for a release. With a real identity, the
#             app also gets the hardened runtime (needed for notarization).
#
# 1. Copies each library that is not part of macOS (Homebrew: librtlsdr,
#    libusb, UHD, Boost, protobuf, abseil, libzmq; the BB60 library) to
#    Contents/Frameworks, with the name of its install name.
# 2. Changes each reference to these libraries to @rpath/<name>, and gives the
#    programs the rpath @executable_path/../Frameworks.
# 3. Signs the libraries, iqgen and then the app, and checks the signature.
cmake_minimum_required(VERSION 3.21)
set(macos ${APP}/Contents/MacOS)
set(fw ${APP}/Contents/Frameworks)
file(MAKE_DIRECTORY ${fw})

file(GET_RUNTIME_DEPENDENCIES
  EXECUTABLES ${EXES}
  DIRECTORIES ${DIRS}
  RESOLVED_DEPENDENCIES_VAR deps
  UNRESOLVED_DEPENDENCIES_VAR missing
  POST_EXCLUDE_REGEXES "^/usr/lib/" "^/System/Library/")
if(missing)
  message(FATAL_ERROR "wvt.app: libraries not found: ${missing}")
endif()

function(run)
  execute_process(COMMAND ${ARGN} RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
  if(rc)
    list(JOIN ARGN " " cmd)
    message(FATAL_ERROR "wvt.app: '${cmd}' failed: ${out}")
  endif()
endfunction()

# The install name (otool -D) of a library: the name that the programs use for it.
function(install_name lib out_var)
  execute_process(COMMAND otool -D ${lib} OUTPUT_VARIABLE out RESULT_VARIABLE rc)
  string(REGEX REPLACE "^[^\n]*:\n" "" out "${out}")
  string(STRIP "${out}" out)
  if(rc OR out STREQUAL "")
    get_filename_component(out ${lib} NAME)
  endif()
  set(${out_var} ${out} PARENT_SCOPE)
endfunction()

set(names "")
foreach(dep IN LISTS deps)
  install_name(${dep} id)
  get_filename_component(name ${id} NAME)
  if(name IN_LIST names)
    continue()  # the same library through two paths
  endif()
  list(APPEND names ${name})
  file(COPY_FILE ${dep} ${fw}/${name})  # the file, not a symbolic link
  file(CHMOD ${fw}/${name} PERMISSIONS OWNER_READ OWNER_WRITE GROUP_READ WORLD_READ)
  run(install_name_tool -id @rpath/${name} ${fw}/${name})
endforeach()
list(LENGTH names n)
message(STATUS "wvt.app: ${n} libraries in Contents/Frameworks")

# Each reference to a bundled library becomes @rpath/<name>.
file(GLOB libs ${fw}/*.dylib)
set(binaries ${macos}/wvt)
if(EXISTS ${macos}/iqgen)
  list(APPEND binaries ${macos}/iqgen)
endif()
foreach(bin IN LISTS binaries libs)
  execute_process(COMMAND otool -L ${bin} OUTPUT_VARIABLE refs)
  string(REPLACE "\n" ";" refs "${refs}")
  list(REMOVE_AT refs 0)  # the file name line
  set(changes "")
  foreach(line IN LISTS refs)
    if(NOT line MATCHES "^[ \t]+[^ ]+ \\(")
      continue()
    endif()
    string(REGEX REPLACE "^[ \t]+([^ ]+) \\(.*$" "\\1" ref "${line}")
    get_filename_component(name "${ref}" NAME)
    if(name IN_LIST names AND NOT ref STREQUAL "@rpath/${name}")
      list(APPEND changes -change ${ref} @rpath/${name})
    endif()
  endforeach()
  if(changes)
    run(install_name_tool ${changes} ${bin})
  endif()
endforeach()
foreach(bin IN LISTS binaries)
  execute_process(COMMAND install_name_tool -add_rpath @executable_path/../Frameworks ${bin}
                  OUTPUT_QUIET ERROR_QUIET)  # fails only when the rpath is already there
endforeach()

# Sign from the inside out: the libraries, iqgen, then the app (it seals the rest).
set(sign codesign --force --sign "${IDENTITY}")
if(NOT IDENTITY STREQUAL "-")
  list(APPEND sign --options runtime --timestamp)
endif()
foreach(f IN LISTS libs)
  run(${sign} ${f})
endforeach()
if(EXISTS ${macos}/iqgen)
  run(${sign} ${macos}/iqgen)
endif()
run(${sign} ${APP})
run(codesign --verify --deep --strict ${APP})
message(STATUS "wvt.app: signed (${IDENTITY})")
