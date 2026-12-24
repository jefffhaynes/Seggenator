# Downloads the RISC-V compiler for this computer into .compiler/, unless it is there already:
#
#   cmake -P cmake/get-compiler.cmake

include(${CMAKE_CURRENT_LIST_DIR}/compiler.cmake)

if(EXISTS ${COMPILER_DIRECTORY}/bin)
  message(STATUS "Already here: ${COMPILER_DIRECTORY}")
  return()
endif()

cmake_host_system_information(RESULT system QUERY OS_NAME)
cmake_host_system_information(RESULT processor QUERY OS_PLATFORM)
string(TOLOWER "${system}-${processor}" computer)

if(computer MATCHES "^linux-(x86_64|amd64)$")
  set(package linux-x64.tar.gz)
  set(hash aaaa8060c914851a3e5ee1ba82cc3d6f80972f90638a05c6e823a37557a33758)
elseif(computer MATCHES "^linux-(aarch64|arm64)$")
  set(package linux-arm64.tar.gz)
  set(hash 4e60e2a54c16385e4e2476d08240f857495d5a61609d97e1ee49f72875a6ec1e)
elseif(computer MATCHES "^mac.*-arm64$")
  set(package darwin-arm64.tar.gz)
  set(hash 6588e8351455fad8aca37551f0e5a5543f3346bfa9a837cf03cbd3bdd4989f8f)
elseif(computer MATCHES "^mac.*-x86_64$")
  set(package darwin-x64.tar.gz)
  set(hash 98e83f097b10163869dabffd58389ac8e4eb41bae0f67124569158655be593ea)
elseif(computer MATCHES "^windows-(amd64|x86_64|arm64)$")
  set(package win32-x64.zip)
  set(hash 85ef714dacd273b1dadf4af4892774520ac01915bfa6da816a56e7e41591e09e)
else()
  message(FATAL_ERROR "No packaged compiler for ${computer}")
endif()

set(name xpack-riscv-none-elf-gcc-${COMPILER_VERSION}-${package})
set(url https://github.com/xpack-dev-tools/riscv-none-elf-gcc-xpack/releases/download/v${COMPILER_VERSION}/${name})
cmake_path(GET COMPILER_DIRECTORY PARENT_PATH parent)
set(archive ${parent}/${name})

message(STATUS "Downloading ${url}")
file(DOWNLOAD ${url} ${archive} EXPECTED_HASH SHA256=${hash} STATUS status)
list(GET status 0 code)
if(NOT code EQUAL 0)
  list(GET status 1 reason)
  file(REMOVE ${archive})
  message(FATAL_ERROR "Download failed: ${reason}")
endif()

message(STATUS "Unpacking into ${COMPILER_DIRECTORY}")
file(ARCHIVE_EXTRACT INPUT ${archive} DESTINATION ${parent})
file(REMOVE ${archive})
