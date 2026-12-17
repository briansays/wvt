# --record-on-signal through the real program (issue #121): the simulated
# receiver has a chirp that crosses the band every 2 s. In a channel with no other
# signal, two chirps make two recordings of their own, each one with some time
# before and after the chirp. The 2 s between them are long enough for a slow
# computer or a sanitizer build, whose rows are longer.
# -DWVT=<wvt> -DDIR=<scratch folder>
file(REMOVE_RECURSE ${DIR})
file(MAKE_DIRECTORY ${DIR})
execute_process(COMMAND ${WVT} --no-log-file --no-config --device sim -r 2M -c 100M --chan -400k:200k --no-gui
                        --record ${DIR}/r --record-on-signal --signal-opt before=0.2,after=0.3,count=2
                RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out TIMEOUT 60)
if(NOT rc EQUAL 0)
  message(FATAL_ERROR "--record-on-signal failed (${rc}): ${out}")
endif()
file(GLOB data ${DIR}/r_sig000[12]_*.sigmf-data)
list(LENGTH data n)
file(GLOB all ${DIR}/*.sigmf-data)
list(LENGTH all nall)
if(NOT n EQUAL 2 OR NOT nall EQUAL 2)
  message(FATAL_ERROR "not two recordings: ${all}\n${out}")
endif()
foreach(f IN LISTS data)
  # ci16 at 2 MS/s: 8000 bytes in a millisecond. At least the time before and after.
  file(SIZE ${f} size)
  if(size LESS 4000000)
    message(FATAL_ERROR "${f} has ${size} bytes, less than 0.5 s\n${out}")
  endif()
  string(REPLACE ".sigmf-data" ".sigmf-meta" meta ${f})
  if(NOT EXISTS ${meta})
    message(FATAL_ERROR "no metadata for ${f}")
  endif()
endforeach()
# the chirp is in the recording, not at its start: the time before it is there
list(GET data 0 f)
string(REPLACE ".sigmf-data" ".sigmf-meta" meta ${f})
execute_process(COMMAND ${WVT} --no-log-file --no-config ${meta} --chan -400k:200k --analyze detect
                        --analyze-opt min-bw=20k --analyze-out -
                RESULT_VARIABLE rc OUTPUT_VARIABLE rep ERROR_VARIABLE err)
if(rc OR NOT rep MATCHES "snr_db\n0\\.[1-9]")
  message(FATAL_ERROR "no chirp after 0.1 s or more in ${f}:\n${rep}${err}")
endif()
# refusals
foreach(args "--device;sim;--no-gui;--record-on-signal" "--device;sim;--no-gui;--record;${DIR}/x;--signal-opt;after=1"
             "--device;sim;--no-gui;--record;${DIR}/x;--record-on-signal;--signal-opt;foo=1")
  execute_process(COMMAND ${WVT} --no-log-file --no-config ${args} RESULT_VARIABLE rc OUTPUT_QUIET ERROR_QUIET TIMEOUT 20)
  if(NOT rc EQUAL 2)
    message(FATAL_ERROR "not refused (${rc}): ${args}")
  endif()
endforeach()
file(REMOVE_RECURSE ${DIR})
message("--record-on-signal: two chirps, two recordings")
