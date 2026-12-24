# cmake -DIMAGE=<file.bin> -DPROGRAM=<file.elf> -DNM=<nm> -P check-image.cmake
#
# Looks at the first words of an image, which no test on a PC can run. A mistake here would give a
# probe that doesn't start, or never shows up on USB, and that only the test pads can bring back.

cmake_minimum_required(VERSION 3.25)

file(SIZE ${IMAGE} length)
execute_process(COMMAND ${NM} ${PROGRAM} OUTPUT_VARIABLE symbols COMMAND_ERROR_IS_FATAL ANY)

# Sets `result` to the image's word with this number, as 8 hexadecimal digits.
function(read_word number result)
  math(EXPR offset "4 * ${number}")
  file(READ ${IMAGE} bytes OFFSET ${offset} LIMIT 4 HEX)
  string(REGEX REPLACE "(..)(..)(..)(..)" "\\4\\3\\2\\1" word ${bytes})
  set(${result} ${word} PARENT_SCOPE)
endfunction()

# Fails unless the vector table has the function `name` for the interrupt with this number.
function(expect number name)
  read_word(${number} address)
  if(NOT symbols MATCHES "${address} [tT] ${name}\n")
    message(FATAL_ERROR "${IMAGE} does not have ${name} for interrupt ${number}")
  endif()
endfunction()

# The first word is a jump over the table to the start-up code. The bootloader refuses an
# application that begins with anything else.
read_word(0 word)
math(EXPR opcode "0x${word} & 0xFFF")
if(NOT opcode EQUAL 0x06F)
  message(FATAL_ERROR "${IMAGE} does not begin with a jump")
endif()

# The second is the image's length. The linker script computes it, and the bootloader refuses an
# application for which it is wrong.
read_word(1 word)
math(EXPR stated "0x${word}")
if(NOT stated EQUAL length)
  message(FATAL_ERROR "${IMAGE} has ${length} bytes, but says that it has ${stated}")
endif()

# The other words are the vector table. The numbers are from the reference manual, table 9-3: a
# fault, the calls from two modes and a breakpoint, then DMA1's channel 5, TIM6, DMA2's channel 3
# and the high-speed USB controller. TinyUSB's handler counts on the core to save the registers;
# the others save them themselves.
foreach(number RANGE 2 103)
  if(number MATCHES "^(3|5|8|9)$")
    expect(${number} exception_entry)
  elseif(number MATCHES "^(31|70|74)$")
    expect(${number} "_ZN[A-Za-z0-9_]*4GateILj[0-9]EE5enterEv")
  elseif(number EQUAL 85)
    expect(${number} dcd_int_handler_fast)
  else()
    expect(${number} unexpected_interrupt_entry)
  endif()
endforeach()
