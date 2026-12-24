# Third-party sources, each pinned to exact contents.

include(FetchContent)

# TinyUSB: a commit from its main branch rather than release 0.21.0, whose driver for this chip's
# USB controller lacks later fixes for lost packets and stalled endpoints. Move to the next
# release once there is one.
FetchContent_Declare(tinyusb
  URL https://codeload.github.com/hathach/tinyusb/tar.gz/2d09fd9ba9179ce2ed3853a685d65bfbd35165a6
  URL_HASH SHA256=42b8d26e2c1fa861e7a0f97d7c8a80216a1f0885c8c811fefa546346fd9eafdc
  DOWNLOAD_NAME tinyusb.tar.gz
  # Only the sources are wanted, not the library's own build: name a directory without one.
  SOURCE_SUBDIR none
)

# doctest: the unit tests' framework.
FetchContent_Declare(doctest
  URL https://codeload.github.com/doctest/doctest/tar.gz/refs/tags/v2.5.3
  URL_HASH SHA256=174ebc4e769928959614789c5b4e9c3d0a0f81a62bb608756b127bfebfb21331
  DOWNLOAD_NAME doctest.tar.gz
  SOURCE_SUBDIR none
)
