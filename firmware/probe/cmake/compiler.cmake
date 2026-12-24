# Which compiler builds the chip's image: xPack's GCC for bare-metal RISC-V.

set(COMPILER_VERSION 15.2.0-1)
set(COMPILER_DIRECTORY ${CMAKE_CURRENT_LIST_DIR}/../.compiler/xpack-riscv-none-elf-gcc-${COMPILER_VERSION})
cmake_path(NORMAL_PATH COMPILER_DIRECTORY)
