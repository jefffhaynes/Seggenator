# The warnings our own code has to be free of. Third-party code is not held to them.

option(WARNINGS_ARE_ERRORS "Fail the build on a compiler warning" ON)

add_library(strict_warnings INTERFACE)
target_compile_options(strict_warnings INTERFACE
  -Wall
  -Wextra
  -Wpedantic
  -Wcast-align
  -Wconversion
  -Wdouble-promotion
  -Wimplicit-fallthrough
  -Wnon-virtual-dtor
  -Wold-style-cast
  -Woverloaded-virtual
  -Wshadow
  -Wsign-conversion
  -Wundef
  $<$<BOOL:${WARNINGS_ARE_ERRORS}>:-Werror>
)
