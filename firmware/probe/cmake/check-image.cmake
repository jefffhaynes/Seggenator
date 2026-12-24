# cmake -DIMAGE=<file.bin> -P check-image.cmake
#
# Fails unless the image is as long as its second word says. The linker script computes that word,
# and the bootloader refuses an application for which it is wrong.

cmake_minimum_required(VERSION 3.25)

file(SIZE ${IMAGE} length)
file(READ ${IMAGE} word OFFSET 4 LIMIT 4 HEX)
string(REGEX REPLACE "(..)(..)(..)(..)" "0x\\4\\3\\2\\1" word ${word})
math(EXPR stated ${word})
if(NOT stated EQUAL length)
  message(FATAL_ERROR "${IMAGE} has ${length} bytes, but says that it has ${stated}")
endif()
