# Session round trip through the real program (issue #76): open a test
# recording with options and write a session, open that session and write
# it again; the two files must be the same, so every value the App saves
# is also put back. With an X server (Xvfb in CI) or a Windows desktop it
# opens the window; without one it draws the window in memory (--headless).
# -DWVT=<wvt> -DIQGEN=<iqgen> -DDIR=<scratch folder>
set(_draw --software)
# NATIVE=1: the Cocoa window on macOS, which needs no DISPLAY.
if(NOT DEFINED ENV{DISPLAY} AND NOT CMAKE_HOST_WIN32 AND NOT NATIVE)
  set(_draw --headless)
endif()
file(REMOVE_RECURSE ${DIR})
file(MAKE_DIRECTORY ${DIR})
execute_process(COMMAND ${IQGEN} ${DIR}/rec.sigmf-data --fmt ci16 RESULT_VARIABLE rc OUTPUT_QUIET)
if(rc)
  message(FATAL_ERROR "iqgen failed")
endif()
set(_first ${DIR}/rec.sigmf-meta --view 0.5:0.75 --chan 150k:30k --segment 0.25:1.75 --analyze pulses
  --analyze-opt threshold=9.5,smooth=4,nfft=8192 --session-out ${DIR}/a.wvtsession.json)
execute_process(COMMAND ${WVT} --no-log-file ${_draw} ${_first} RESULT_VARIABLE rc ERROR_VARIABLE out)
if(out MATCHES "cannot open X display|no display:")
  # DISPLAY is set, but the X server does not answer: draw in memory.
  set(_draw --headless)
  execute_process(COMMAND ${WVT} --no-log-file ${_draw} ${_first} RESULT_VARIABLE rc ERROR_VARIABLE out)
endif()
if(rc)
  message(FATAL_ERROR "first --session-out failed: ${out}")
endif()
execute_process(COMMAND ${WVT} --no-log-file ${_draw} ${DIR}/a.wvtsession.json --session-out ${DIR}/b.wvtsession.json
                RESULT_VARIABLE rc ERROR_VARIABLE out)
if(rc)
  message(FATAL_ERROR "second --session-out failed: ${out}")
endif()
file(READ ${DIR}/a.wvtsession.json a)
file(READ ${DIR}/b.wvtsession.json b)
if(NOT a STREQUAL b)
  message(FATAL_ERROR "the session changed when opened and saved again:\n${a}\n---\n${b}")
endif()
if(NOT a MATCHES "\"offset_hz\": 150000" OR NOT a MATCHES "\"t0_s\": 0.5" OR NOT a MATCHES "\"segment_s\": \\[0.25, 1.75\\]"
   OR NOT a MATCHES "\"analysis\": {\"open\": true, \"tab\": \"pulses\"" OR NOT a MATCHES "\"threshold_db\": 9.5"
   OR NOT a MATCHES "\"smooth\": 4" OR NOT a MATCHES "\"spectrum\": {\"nfft\": 8192")
  message(FATAL_ERROR "the session does not have the options:\n${a}")
endif()
file(REMOVE_RECURSE ${DIR})
message("session round trip: the same file")
