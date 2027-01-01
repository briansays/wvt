# The Analysis window and --analyze through the real program (issue #111).
# Makes a pulsed recording with the signal generator, then:
#   MODE=cli:    --analyze KIND --analyze-out for each kind (no X server);
#                checks the report of each one and the refusals.
#   MODE=window: opens the window on each tab and takes a screenshot, so that
#                each tab draws its result. In a window with an X server
#                (Xvfb in CI) or a Windows desktop; else in memory (--headless).
# -DWVT=<wvt> -DDIR=<scratch folder> -DMODE=cli|window
set(KINDS measure spectrum histogram constellation pulses correlation symbols cyclo demod detect phasenoise rangedoppler identify)
set(_draw --software)
# NATIVE=1: the Cocoa window on macOS, which needs no DISPLAY.
if(NOT DEFINED ENV{DISPLAY} AND NOT CMAKE_HOST_WIN32 AND NOT NATIVE)
  set(_draw --headless)
endif()
file(REMOVE_RECURSE ${DIR})
file(MAKE_DIRECTORY ${DIR})
execute_process(COMMAND ${WVT} --no-log-file --no-config --gen pulsed -r 10M -c 1G --pri 100u --pw 10u --snr 30
                        --gen-duration 0.01 --gen-out ${DIR}/pul
                RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
if(rc)
  message(FATAL_ERROR "the generator failed: ${out}")
endif()
file(GLOB meta ${DIR}/pul*.sigmf-meta)
if(NOT meta)
  message(FATAL_ERROR "no recording: ${out}")
endif()

if(MODE STREQUAL "cli")
  foreach(k IN LISTS KINDS)
    execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze ${k} --analyze-out ${DIR}/${k}.csv
                    RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
    if(rc)
      message(FATAL_ERROR "--analyze ${k} failed: ${out}")
    endif()
    file(READ ${DIR}/${k}.csv text)
    if(NOT text MATCHES "^# wvt analysis: ${k}\n")
      message(FATAL_ERROR "--analyze ${k}: no header:\n${text}")
    endif()
  endforeach()
  file(READ ${DIR}/pulses.csv text)
  if(NOT text MATCHES "# pulses=99 ")
    message(FATAL_ERROR "--analyze pulses: not 99 pulses (the first starts at sample 0):\n${text}")
  endif()
  file(READ ${DIR}/identify.csv text)
  if(NOT text MATCHES "\nform,(high|medium),[0-9.]+,\"Pulses, [^\n]*PRI 100 us")
    message(FATAL_ERROR "--analyze identify: the pulse train is not pulses with a PRI of 100 us:\n${text}")
  endif()
  # JSON (issue #121): each kind parses (string(JSON) needs CMake 3.19)
  if(NOT CMAKE_VERSION VERSION_LESS 3.19)
    foreach(k IN LISTS KINDS)
      execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze ${k} --analyze-out ${DIR}/${k}.json
                      RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
      if(rc)
        message(FATAL_ERROR "--analyze ${k} to JSON failed: ${out}")
      endif()
      file(READ ${DIR}/${k}.json js)
      string(JSON got ERROR_VARIABLE jerr GET "${js}" kind)
      string(JSON nres ERROR_VARIABLE jerr2 LENGTH "${js}" result)
      if(jerr OR jerr2 OR NOT got STREQUAL k OR nres LESS 1)
        message(FATAL_ERROR "--analyze ${k}: the JSON is not right (${jerr} ${jerr2}):\n${js}")
      endif()
    endforeach()
    file(READ ${DIR}/pulses.json js)
    string(JSON npulses LENGTH "${js}" result pulses)
    string(JSON pri0 TYPE "${js}" result pulses 0 pri_s)
    if(NOT npulses EQUAL 99 OR NOT pri0 STREQUAL "NULL")
      message(FATAL_ERROR "--analyze pulses to JSON: ${npulses} pulses (99), the first PRI is ${pri0} (NULL)")
    endif()
    execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze measure --analyze-format json --analyze-out -
                    RESULT_VARIABLE rc OUTPUT_VARIABLE js ERROR_VARIABLE err)
    string(JSON got ERROR_VARIABLE jerr GET "${js}" kind)
    if(rc OR jerr)
      message(FATAL_ERROR "--analyze-format json to the terminal failed: ${jerr} ${err}${js}")
    endif()
    execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze spectrum --view 0:0.000001
                            --analyze-format json --analyze-out -
                    RESULT_VARIABLE rc OUTPUT_VARIABLE js ERROR_VARIABLE err)
    string(JSON got ERROR_VARIABLE jerr GET "${js}" error)
    if(NOT rc OR jerr)
      message(FATAL_ERROR "a region that is too short: no error in the JSON (${rc}): ${js}")
    endif()
  endif()
  # detection: the pulse train is one signal of 10 ms
  file(READ ${DIR}/detect.csv text)
  if(NOT text MATCHES "\n0\\.000000000,0\\.010000000,0\\.01,")
    message(FATAL_ERROR "--analyze detect: the pulse train is not one signal of 10 ms:\n${text}")
  endif()
  # --analyze-annotate writes the signals into the recording's metadata, and a
  # second run replaces them (issue #121)
  foreach(run 1 2)
    execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze detect --analyze-out -
                            --analyze-annotate
                    RESULT_VARIABLE rc OUTPUT_VARIABLE rep ERROR_VARIABLE err)
    if(rc OR NOT rep MATCHES "# signals=([0-9]+) ")
      message(FATAL_ERROR "--analyze-annotate failed (run ${run}): ${err}${rep}")
    endif()
    set(nsig ${CMAKE_MATCH_1})
  endforeach()
  # one annotation for each signal (not two: the second run replaced the first),
  # and the pulse train of 10 ms
  file(READ ${meta} mtext)
  string(REGEX MATCHALL "\"core:generator\": \"wvt detect\"" gens "${mtext}")
  list(LENGTH gens ngens)
  if(NOT ngens EQUAL nsig OR NOT mtext MATCHES "\"core:sample_start\": 0, \"core:sample_count\": 100000,")
    message(FATAL_ERROR "--analyze-annotate: ${ngens} annotations for ${nsig} signals, or no 10 ms one at 0:\n${mtext}")
  endif()
  if(NOT err MATCHES "\\(${nsig} replaced\\)")
    message(FATAL_ERROR "--analyze-annotate: the second run did not replace the ${nsig} of the first: ${err}")
  endif()
  # the template: the second pulse (100 us to 110 us)
  execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze correlation
                          --analyze-opt template=98u:112u,threshold=0.9 --analyze-out -
                  RESULT_VARIABLE rc OUTPUT_VARIABLE text ERROR_VARIABLE err)
  if(rc OR NOT text MATCHES "hits=99")
    message(FATAL_ERROR "the template search does not find the 99 pulses: ${text}${err}")
  endif()
  # refusals: a bad option, a file that exists
  execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze spectrum --analyze-opt nfft=7 --analyze-out -
                  RESULT_VARIABLE rc OUTPUT_QUIET ERROR_VARIABLE err)
  if(NOT rc EQUAL 2 OR NOT err MATCHES "nfft wants")
    message(FATAL_ERROR "a bad --analyze-opt is not refused (${rc}): ${err}")
  endif()
  execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --analyze spectrum --analyze-out ${DIR}/spectrum.csv
                  RESULT_VARIABLE rc OUTPUT_QUIET ERROR_VARIABLE err)
  if(NOT rc OR NOT err MATCHES "does not replace")
    message(FATAL_ERROR "--analyze-out replaced a file (${rc}): ${err}")
  endif()
  file(REMOVE_RECURSE ${DIR})
  message("--analyze: every kind wrote its report")
  return()
endif()

# demod-raster: the Demodulation tab with the bits as a raster (issue #151)
foreach(k IN LISTS KINDS ITEMS demod-raster)
  set(_kind ${k})
  set(_opt cursors=1)
  if(k STREQUAL "demod-raster")
    set(_kind demod)
    set(_opt cursors=1,bits=raster)
  endif()
  set(_args --geometry 1400x900 ${meta} --view 0:0.002 --analyze ${_kind} --analyze-opt ${_opt}
    --screenshot ${DIR}/${k}.ppm)
  execute_process(COMMAND ${WVT} --no-log-file --no-config ${_draw} ${_args}
                  RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
  if(out MATCHES "cannot open X display|no display:")
    # DISPLAY is set, but the X server does not answer: draw in memory.
    set(_draw --headless)
    execute_process(COMMAND ${WVT} --no-log-file --no-config ${_draw} ${_args}
                    RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
  endif()
  if(rc)
    message(FATAL_ERROR "the Analysis window on ${k} failed: ${out}")
  endif()
  if(NOT EXISTS ${DIR}/${k}.ppm)
    message(FATAL_ERROR "no screenshot of the ${k} tab: ${out}")
  endif()
  file(SIZE ${DIR}/${k}.ppm size)
  if(size LESS 100000)
    message(FATAL_ERROR "the screenshot of the ${k} tab is too small (${size} bytes)")
  endif()
endforeach()
file(REMOVE_RECURSE ${DIR})
message("the Analysis window drew each tab")
