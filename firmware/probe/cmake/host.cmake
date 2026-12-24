# The firmware on a simulated probe, and its tests.

option(SANITIZERS "Look for memory errors and undefined behaviour while the tests run" ON)

if(SANITIZERS)
  add_compile_options(-fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer)
  add_link_options(-fsanitize=address,undefined)
  target_compile_options(firmware PRIVATE
    -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer)
endif()

target_sources(firmware PRIVATE src/platform/simulated/platform.cpp)
target_include_directories(firmware PUBLIC src/platform/simulated)

add_library(simulator STATIC
  tests/simulator/analog_model.cpp
  tests/simulator/clock_model.cpp
  tests/simulator/delayed_line.cpp
  tests/simulator/dma_model.cpp
  tests/simulator/flash_model.cpp
  tests/simulator/gpio_model.cpp
  tests/simulator/interrupt_controller.cpp
  tests/simulator/memory_map.cpp
  tests/simulator/probe_model.cpp
  tests/simulator/serial_model.cpp
  tests/simulator/spi_model.cpp
  tests/simulator/tap_chain.cpp
  tests/simulator/timer_model.cpp
  tests/simulator/uart_model.cpp
  tests/simulator/watchdog_model.cpp
)
target_include_directories(simulator PUBLIC tests)
target_link_libraries(simulator PUBLIC firmware PRIVATE strict_warnings)
lint(simulator)

# The application's USB side, with the real USB stack and a computer on the other end. Apart from the
# simulator because the bootloader has a USB side of its own, and a program can hold only one.
include(cmake/tinyusb.cmake)
add_library(usb-host STATIC
  src/usb/stack.cpp
  src/usb/tinyusb.cpp
  tests/simulator/usb_controller.cpp
  tests/simulator/usb_host.cpp
)
target_link_libraries(usb-host PUBLIC simulator tinyusb PRIVATE strict_warnings)
lint(usb-host)

FetchContent_MakeAvailable(doctest)

add_executable(unit-tests
  tests/unit/application_test.cpp
  tests/unit/board_test.cpp
  tests/unit/byte_io_test.cpp
  tests/unit/chip_test.cpp
  tests/unit/dap_interface_test.cpp
  tests/unit/dap_test.cpp
  tests/unit/descriptors_test.cpp
  tests/unit/enumeration_test.cpp
  tests/unit/jtag_test.cpp
  tests/unit/main.cpp
  tests/unit/native_protocol_test.cpp
  tests/unit/serial_port_test.cpp
  tests/unit/swd_test.cpp
  tests/unit/target_supply_test.cpp
  tests/unit/trace_test.cpp
)
target_include_directories(unit-tests SYSTEM PRIVATE ${doctest_SOURCE_DIR})
target_link_libraries(unit-tests PRIVATE usb-host strict_warnings)
lint(unit-tests)

enable_testing()
set(random_packets "random packets break nothing")
add_test(NAME unit COMMAND unit-tests "--test-case-exclude=${random_packets}: *")
foreach(seed 1 2 3 4)
  add_test(NAME random-packets-${seed} COMMAND unit-tests "--test-case=${random_packets}: ${seed}")
  # A name that matches nothing would pass without this.
  set_tests_properties(random-packets-${seed} PROPERTIES
    PASS_REGULAR_EXPRESSION "test cases: +1 \\| +1 passed")
endforeach()

# What the end-to-end tests link: the firmware's debug side and the simulated probe behind a C
# interface. See tests/end-to-end.
add_library(probe-bridge STATIC tests/end-to-end/bridge.cpp)
target_link_libraries(probe-bridge PRIVATE usb-host strict_warnings)
lint(probe-bridge)
