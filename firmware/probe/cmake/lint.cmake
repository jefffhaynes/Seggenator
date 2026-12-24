# Checks our own code against STYLE.md while compiling it: configure with -DLINT=ON.
#
# It takes clang-tidy 23 or later. lint-requirements.txt has the version that CI uses.

option(LINT "Check our own code with clang-tidy while compiling it" OFF)

if(LINT)
  find_program(CLANG_TIDY clang-tidy REQUIRED)
  # The flag turns on the checks that .clang-tidy itself defines.
  set(lint_command ${CLANG_TIDY} --experimental-custom-checks --quiet)
  if(CMAKE_CROSSCOMPILING)
    # Clang reads the code as the cross compiler does: same architecture, same headers.
    list(APPEND lint_command
      --extra-arg=--target=riscv32-unknown-elf --extra-arg=-nostdinc --extra-arg=-Qunused-arguments
      # Clang doesn't know these options.
      --removed-arg=-fno-partial-inlining --removed-arg=-fno-ipa-icf)
    foreach(directory IN LISTS CMAKE_CXX_IMPLICIT_INCLUDE_DIRECTORIES)
      list(APPEND lint_command --extra-arg=-isystem${directory})
    endforeach()
  endif()
endif()

# lint(<target>...): checks the C++ sources of these targets.
function(lint)
  if(LINT)
    set_target_properties(${ARGV} PROPERTIES CXX_CLANG_TIDY "${lint_command}")
  endif()
endfunction()
