# The probe-hs firmware in C++.
#
# Two builds share these sources (see CMakePresets.json):
#
#   chip   the firmware image, with the RISC-V compiler that `cmake -P cmake/get-compiler.cmake`
#          downloads
#   host   the same code for the PC, on a simulated chip, with its tests

cmake_minimum_required(VERSION 3.25)
project(probe-hs VERSION 0.1.0 LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_C_STANDARD 11)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

include(cmake/dependencies.cmake)
include(cmake/lint.cmake)
include(cmake/warnings.cmake)

configure_file(src/board/identity.hpp.in generated/board/identity.hpp @ONLY)

# Everything that runs in both builds. The chip and the board are in here: their drivers reach
# the registers through platform.hpp, which each build takes from its own directory.
add_library(firmware STATIC
  src/app/application.cpp
  src/board/board.cpp
  src/board/serial_port.cpp
  src/board/target_supply.cpp
  src/chip/adc.cpp
  src/chip/backup_memory.cpp
  src/chip/clock_tree.cpp
  src/chip/dma.cpp
  src/chip/failed_starts.cpp
  src/chip/fault_log.cpp
  src/chip/flash.cpp
  src/chip/flash_controller.cpp
  src/chip/gpio.cpp
  src/chip/interval_timer.cpp
  src/chip/peripheral.cpp
  src/chip/pin_remap.cpp
  src/chip/receive_ring.cpp
  src/chip/reset.cpp
  src/chip/spi.cpp
  src/chip/time.cpp
  src/chip/uart.cpp
  src/chip/watchdog.cpp
  src/chip/write_protection.cpp
  src/debug/dap.cpp
  src/debug/jtag.cpp
  src/debug/native_protocol.cpp
  src/debug/session.cpp
  src/debug/supply_commands.cpp
  src/debug/swd.cpp
  src/debug/trace.cpp
  src/debug/trace_commands.cpp
  src/debug/wire_spi.cpp
  src/usb/dap_interface.cpp
  src/usb/descriptors.cpp
  src/usb/device.cpp
  src/usb/native_interface.cpp
  src/usb/serial_interface.cpp
  src/usb/stream_sender.cpp
)
target_include_directories(firmware PUBLIC src ${PROJECT_BINARY_DIR}/generated)
target_link_libraries(firmware PRIVATE strict_warnings)
lint(firmware)
# Checks that indexes into spans, arrays and strings are in range, and that optional and expected
# values are there before they are used. A failed check resets the probe and says why afterwards.
target_compile_definitions(firmware PUBLIC _GLIBCXX_ASSERTIONS)

if(CMAKE_SYSTEM_PROCESSOR STREQUAL riscv32)
  include(cmake/chip.cmake)
else()
  include(cmake/host.cmake)
endif()
include(cmake/boot.cmake)
