# The USB stack, with the USB functions that the application offers.

FetchContent_MakeAvailable(tinyusb)
add_library(tinyusb STATIC
  ${tinyusb_SOURCE_DIR}/src/tusb.c
  ${tinyusb_SOURCE_DIR}/src/common/tusb_fifo.c
  ${tinyusb_SOURCE_DIR}/src/device/usbd.c
  ${tinyusb_SOURCE_DIR}/src/class/dfu/dfu_rt_device.c
)
target_include_directories(tinyusb SYSTEM PUBLIC ${tinyusb_SOURCE_DIR}/src src/usb/tinyusb)

if(CMAKE_CROSSCOMPILING)
  target_sources(tinyusb PRIVATE
    ${tinyusb_SOURCE_DIR}/src/portable/wch/usbhs_v1/dcd_wch_usbhs_v1.c)
else()
  # The simulator has a controller of its own. What it throws, such as a reset, has to get through
  # the library's functions.
  target_compile_options(tinyusb PRIVATE -fexceptions)
endif()
