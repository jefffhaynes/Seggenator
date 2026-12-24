# The bootloader: its image in the chip build, and its tests in the host build.

# Its own copy of TinyUSB, because the library is configured when it is compiled and the
# bootloader offers other USB functions than the application.
FetchContent_MakeAvailable(tinyusb)
add_library(tinyusb-boot STATIC
  ${tinyusb_SOURCE_DIR}/src/tusb.c
  ${tinyusb_SOURCE_DIR}/src/common/tusb_fifo.c
  ${tinyusb_SOURCE_DIR}/src/device/usbd.c
  ${tinyusb_SOURCE_DIR}/src/class/dfu/dfu_device.c
)
target_include_directories(tinyusb-boot SYSTEM PUBLIC
  ${tinyusb_SOURCE_DIR}/src src/boot/tinyusb src/usb/tinyusb)

add_library(boot STATIC
  src/boot/bootloader.cpp
  src/boot/descriptors.cpp
  src/boot/device.cpp
  src/boot/image.cpp
  src/boot/launcher.cpp
  src/boot/tinyusb.cpp
  src/boot/updater.cpp
)
target_link_libraries(boot PUBLIC firmware tinyusb-boot PRIVATE strict_warnings)
lint(boot)

if(CMAKE_CROSSCOMPILING)
  target_compile_options(boot PRIVATE -Wframe-larger-than=512)
  target_sources(tinyusb-boot PRIVATE
    ${tinyusb_SOURCE_DIR}/src/portable/wch/usbhs_v1/dcd_wch_usbhs_v1.c)

  add_executable(probe-hs-boot src/boot/main.cpp src/chip/startup.cpp)
  target_link_libraries(probe-hs-boot PRIVATE boot strict_warnings)
  add_image(probe-hs-boot ${PROJECT_SOURCE_DIR}/src/boot/bootloader.ld)
  lint(probe-hs-boot)
  return()
endif()

# What the simulator throws, such as a reset, has to get through the library's functions.
target_compile_options(tinyusb-boot PRIVATE -fexceptions)

# A program of its own, because the unit tests stand in for the application's USB stack and these
# use the real one, on a simulated host.
add_executable(boot-tests
  tests/boot/dfu_host.cpp
  tests/boot/flash_test.cpp
  tests/boot/launcher_test.cpp
  tests/boot/update_test.cpp
  tests/boot/updater_test.cpp
  tests/unit/main.cpp
)
target_include_directories(boot-tests SYSTEM PRIVATE ${doctest_SOURCE_DIR})
target_link_libraries(boot-tests PRIVATE simulator boot strict_warnings)
lint(boot-tests)
add_test(NAME boot COMMAND boot-tests)
