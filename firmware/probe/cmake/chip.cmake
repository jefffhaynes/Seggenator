# The firmware image.

add_compile_options(
  -ffunction-sections
  -fdata-sections
  -fno-common
  # Errors are values (see STYLE.md), nothing looks up a type at run time, and every static object
  # is initialised by the compiler.
  $<$<COMPILE_LANGUAGE:CXX>:-fno-exceptions>
  $<$<COMPILE_LANGUAGE:CXX>:-fno-rtti>
  $<$<COMPILE_LANGUAGE:CXX>:-fno-threadsafe-statics>
  -fno-asynchronous-unwind-tables
)
get_directory_property(options COMPILE_OPTIONS)
target_compile_options(firmware PRIVATE ${options})
target_include_directories(firmware PUBLIC src/platform/ch32v305)

# The stack is 4 KiB, so no function may take a large part of it.
target_compile_options(firmware PRIVATE -Wframe-larger-than=512)

FetchContent_MakeAvailable(tinyusb)
add_library(tinyusb STATIC
  ${tinyusb_SOURCE_DIR}/src/tusb.c
  ${tinyusb_SOURCE_DIR}/src/common/tusb_fifo.c
  ${tinyusb_SOURCE_DIR}/src/device/usbd.c
  ${tinyusb_SOURCE_DIR}/src/class/dfu/dfu_rt_device.c
  ${tinyusb_SOURCE_DIR}/src/portable/wch/usbhs_v1/dcd_wch_usbhs_v1.c
)
target_include_directories(tinyusb SYSTEM PUBLIC ${tinyusb_SOURCE_DIR}/src src/usb/tinyusb)

# add_image(<target> <linker script>): makes the target an image for the chip's flash, as
# <target>.elf and <target>.bin.
function(add_image target script)
  set(sections ${PROJECT_SOURCE_DIR}/src/chip)
  target_compile_options(${target} PRIVATE -Wframe-larger-than=512)
  target_link_options(${target} PRIVATE
    -nostartfiles
    --specs=nano.specs
    -L${sections}
    -T${script}
    -Wl,--gc-sections
    -Wl,--fatal-warnings
    -Wl,-Map=$<TARGET_FILE_DIR:${target}>/${target}.map
    -Wl,--print-memory-usage
  )
  set_target_properties(${target} PROPERTIES
    SUFFIX .elf
    LINK_DEPENDS "${script};${sections}/sections.ld"
  )
  add_custom_command(TARGET ${target} POST_BUILD
    COMMAND ${CMAKE_OBJCOPY} -O binary $<TARGET_FILE:${target}>
            $<TARGET_FILE_DIR:${target}>/${target}.bin
    COMMAND ${CMAKE_COMMAND} -DIMAGE=$<TARGET_FILE_DIR:${target}>/${target}.bin
            -P ${PROJECT_SOURCE_DIR}/cmake/check-image.cmake
    VERBATIM
  )
endfunction()

add_executable(probe-hs
  src/app/main.cpp
  src/chip/startup.cpp
  src/usb/tinyusb.cpp
)
target_link_libraries(probe-hs PRIVATE firmware tinyusb strict_warnings)
add_image(probe-hs ${PROJECT_SOURCE_DIR}/src/chip/application.ld)
lint(probe-hs)
