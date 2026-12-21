# Suppression from the command line (issue #161): iqgen writes a recording with
# several signals, then wvt exports it with --suppress. The export must say how
# many signals it found and suppressed, keep the size of the source, and write
# the suppressed boxes into the metadata. A bad rules file is refused.
# -DWVT=<wvt> -DIQGEN=<iqgen> -DDIR=<scratch folder>
file(REMOVE_RECURSE ${DIR})
file(MAKE_DIRECTORY ${DIR})
execute_process(COMMAND ${IQGEN} ${DIR}/in.sigmf-data --fmt ci16 --rate 1e6 --dur 0.5
  RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
if(NOT rc EQUAL 0)
  message(FATAL_ERROR "iqgen: exit code ${rc}: ${out}")
endif()
# No rule: every signal that is found matches.
file(WRITE ${DIR}/rules.json "{\"detect\": {\"threshold_db\": 12}, \"rules\": {}, \"attenuation_db\": 30}\n")
execute_process(
  COMMAND ${WVT} --no-log-file --no-config -v info --extract-out ${DIR}/out --suppress ${DIR}/rules.json ${DIR}/in.sigmf-meta
  RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
message("${out}")
if(NOT rc EQUAL 0)
  message(FATAL_ERROR "--suppress: exit code ${rc}")
endif()
string(REGEX MATCH "([0-9]+) signals found[^,]*, ([0-9]+) match" found "${out}")
if(NOT found OR CMAKE_MATCH_2 EQUAL 0 OR NOT CMAKE_MATCH_1 EQUAL CMAKE_MATCH_2)
  message(FATAL_ERROR "the export does not say that it found and matched the signals: '${found}'")
endif()
string(REGEX MATCH "([0-9]+) signals suppressed" sup "${out}")
if(NOT sup OR CMAKE_MATCH_1 EQUAL 0)
  message(FATAL_ERROR "the export does not say how many signals it suppressed")
endif()
file(SIZE ${DIR}/in.sigmf-data a)
file(SIZE ${DIR}/out.sigmf-data b)
if(NOT a EQUAL b)
  message(FATAL_ERROR "the suppressed copy has ${b} bytes, the source ${a}")
endif()
file(READ ${DIR}/out.sigmf-meta meta)
foreach(want "wvt suppress" "\"suppress\"" "\"attenuation_db\": 30")
  string(FIND "${meta}" "${want}" at)
  if(at EQUAL -1)
    message(FATAL_ERROR "out.sigmf-meta does not hold '${want}'")
  endif()
endforeach()

# A rule that is not known is refused, and nothing is written.
file(WRITE ${DIR}/bad.json "{\"rules\": {\"colour\": {\"lo\": 1, \"hi\": 2}}}\n")
execute_process(
  COMMAND ${WVT} --no-log-file --no-config --extract-out ${DIR}/bad --suppress ${DIR}/bad.json ${DIR}/in.sigmf-meta
  RESULT_VARIABLE rc OUTPUT_VARIABLE out ERROR_VARIABLE out)
if(rc EQUAL 0 OR EXISTS ${DIR}/bad.sigmf-data)
  message(FATAL_ERROR "a bad rules file was not refused: ${out}")
endif()
string(FIND "${out}" "unknown rule" at)
if(at EQUAL -1)
  message(FATAL_ERROR "the error does not name the rule: ${out}")
endif()
