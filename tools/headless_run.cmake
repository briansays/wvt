# The headless backend (--headless, docs/design/macos-native-plan.md): draws
# the window in memory with no display, X server or OpenGL. Unsets DISPLAY,
# writes a screenshot and a session, and checks the size of the screenshot.
# -DWVT=<wvt> -DIQGEN=<iqgen> -DDIR=<scratch folder>
unset(ENV{DISPLAY})
unset(ENV{WAYLAND_DISPLAY})
file(REMOVE_RECURSE ${DIR})
file(MAKE_DIRECTORY ${DIR})
execute_process(COMMAND ${IQGEN} ${DIR}/rec.sigmf-data --fmt ci16 RESULT_VARIABLE rc OUTPUT_QUIET)
if(rc)
  message(FATAL_ERROR "iqgen failed")
endif()
execute_process(COMMAND ${WVT} --no-log-file --no-config --headless --geometry 640x480 ${DIR}/rec.sigmf-meta
                        --chan 300k:150k --screenshot ${DIR}/shot.ppm --session-out ${DIR}/s.wvtsession.json
                RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
if(rc)
  message(FATAL_ERROR "wvt --headless failed (${rc}): ${out}")
endif()
file(SIZE ${DIR}/shot.ppm size)
# "P6\n640 480\n255\n" (15 bytes) and 3 bytes for each pixel
math(EXPR want "15 + 640 * 480 * 3")
if(NOT size EQUAL want)
  message(FATAL_ERROR "the screenshot has ${size} bytes, not ${want}")
endif()
if(NOT EXISTS ${DIR}/s.wvtsession.json)
  message(FATAL_ERROR "no session file: ${out}")
endif()
# Without --screenshot or --session-out nobody could close the window.
execute_process(COMMAND ${WVT} --no-log-file --no-config --headless ${DIR}/rec.sigmf-meta
                RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
if(NOT rc EQUAL 2 OR NOT out MATCHES "needs --screenshot or --session-out")
  message(FATAL_ERROR "--headless without an end was not refused (${rc}): ${out}")
endif()
file(REMOVE_RECURSE ${DIR})
message("--headless: screenshot and session written with no display")
