# Cross-compiles for the probe's chip, a CH32V305 with a QingKe V4F core.
#
# The core has single-precision floating point, which the firmware does not use: its interrupt
# entry saves only the integer registers, so code that touches the others would corrupt them.

include(${CMAKE_CURRENT_LIST_DIR}/compiler.cmake)

set(CMAKE_SYSTEM_NAME Generic)
set(CMAKE_SYSTEM_PROCESSOR riscv32)

find_program(RISCV_GXX riscv-none-elf-g++ HINTS ${COMPILER_DIRECTORY}/bin)
if(NOT RISCV_GXX)
  message(FATAL_ERROR "No RISC-V compiler. Get it with: cmake -P cmake/get-compiler.cmake")
endif()
cmake_path(GET RISCV_GXX PARENT_PATH tools)
cmake_path(GET RISCV_GXX EXTENSION suffix)
if(NOT suffix STREQUAL .exe)
  set(suffix "")
endif()

set(CMAKE_C_COMPILER ${tools}/riscv-none-elf-gcc${suffix})
set(CMAKE_CXX_COMPILER ${RISCV_GXX})
set(CMAKE_OBJCOPY ${tools}/riscv-none-elf-objcopy${suffix})
set(CMAKE_SIZE ${tools}/riscv-none-elf-size${suffix})

set(machine "-march=rv32imac_zicsr_zifencei -mabi=ilp32")
set(CMAKE_C_FLAGS_INIT "${machine}")
set(CMAKE_CXX_FLAGS_INIT "${machine}")

# A test program cannot link without the firmware's linker script.
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
