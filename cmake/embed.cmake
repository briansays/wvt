# Converts a binary file into a C++ byte array: -DIN=<file> -DOUT=<cpp> [-DSYMBOL=<name>]
# defines <name>[] and <name>_size (default name: g_embedded_font).
if(NOT SYMBOL)
  set(SYMBOL g_embedded_font)
endif()
file(READ ${IN} HEXDATA HEX)
string(LENGTH "${HEXDATA}" HEXLEN)
math(EXPR NBYTES "${HEXLEN} / 2")
string(REGEX REPLACE "([0-9a-f][0-9a-f])" "0x\\1," BYTES "${HEXDATA}")
file(WRITE ${OUT} "// generated from ${IN}\n#include <cstddef>\nextern const unsigned char ${SYMBOL}[] = {${BYTES}};\nextern const size_t ${SYMBOL}_size = ${NBYTES};\n")
