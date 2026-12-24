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
  # The fault log says where a check failed by an address in flash. These two would have many callers
  # share one address: by leaving the unlikely part of a small function, such as a span's check of
  # its index, in one place when the rest is inlined, and by merging functions that turn out alike.
  -fno-partial-inlining
  -fno-ipa-icf
)
get_directory_property(options COMPILE_OPTIONS)
target_compile_options(firmware PRIVATE ${options})
target_include_directories(firmware PUBLIC src/platform/ch32v305)

# The stack is 4 KiB, so no function may take a large part of it.
target_compile_options(firmware PRIVATE -Wframe-larger-than=512)

include(cmake/tinyusb.cmake)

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
            -DPROGRAM=$<TARGET_FILE:${target}> -DNM=${CMAKE_NM}
            -P ${PROJECT_SOURCE_DIR}/cmake/check-image.cmake
    VERBATIM
  )
endfunction()

add_executable(probe-hs
  src/app/main.cpp
  src/chip/startup.cpp
  src/usb/stack.cpp
  src/usb/tinyusb.cpp
)
target_link_libraries(probe-hs PRIVATE firmware tinyusb strict_warnings)
add_image(probe-hs ${PROJECT_SOURCE_DIR}/src/chip/application.ld)
lint(probe-hs)
