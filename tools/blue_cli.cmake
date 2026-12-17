# BLUE files from the command line (issue #133): the generator writes a type
# 2000 BLUE file, then wvt exports it to raw. The export must find the format,
# rate and frequency in the BLUE header, and copy every sample.
# -DWVT=<wvt> -DDIR=<scratch folder>
file(REMOVE_RECURSE ${DIR})
file(MAKE_DIRECTORY ${DIR})
execute_process(
  COMMAND ${WVT} --no-log-file --no-config --gen cw -r 1M -c 915M --gen-sample ci16 --gen-duration 0.01
          --record-format blue --blue-type 2000 --blue-frame 300 --gen-out ${DIR}/g
  RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
message("${out}")
if(NOT rc EQUAL 0)
  message(FATAL_ERROR "--gen-out: exit code ${rc}")
endif()
file(GLOB blue ${DIR}/g_*.tmp)
if(NOT blue)
  message(FATAL_ERROR "the generator wrote no .tmp file")
endif()
# Read as hex: a text read adds "\n" when a 0x0A byte comes before the first
# newline, and the time code in the header holds one now and then (issue #139).
file(READ ${blue} head LIMIT 64 HEX)
if(NOT head MATCHES "^424c5545")  # "BLUE"
  message(FATAL_ERROR "${blue} does not start with BLUE; the first 64 bytes: ${head}")
endif()

execute_process(
  COMMAND ${WVT} --no-log-file --no-config -v info --extract-out ${DIR}/x --record-format raw ${blue}
  RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
message("${out}")
if(NOT rc EQUAL 0)
  message(FATAL_ERROR "--extract-out: exit code ${rc}")
endif()
foreach(want "complex int16" "1 MS/s at 915 MHz" "10000 samples")
  string(FIND "${out}" "${want}" at)
  if(at EQUAL -1)
    message(FATAL_ERROR "the export of the BLUE file does not say '${want}'")
  endif()
endforeach()
file(SIZE ${DIR}/x.cs16 size)
if(NOT size EQUAL 40000)  # 10 ms at 1 MS/s, ci16: the keywords after the samples are not copied
  message(FATAL_ERROR "the export has ${size} bytes, not 40000")
endif()
