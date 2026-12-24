#pragma once

#include <cstdint>

#include "chip/peripheral.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

/// The chip's checksum unit: CRC-32 with the polynomial 0x04C11DB7, over whole words, highest
/// bit first, from all ones. There is one unit, so one of these at a time.
///
/// Before the clocks are up it is some twenty times faster than doing the same in software.
class Checksum {
 public:
  Checksum() {
    kChecksumUnit.enable();
    kControl.write(kRestart);
  }
  ~Checksum() { kChecksumUnit.disable(); }
  Checksum(const Checksum&) = delete;
  Checksum& operator=(const Checksum&) = delete;

  [[gnu::always_inline]] void add(std::uint32_t word) { kData.write(word); }
  [[nodiscard]] std::uint32_t value() const { return kData.read(); }

 private:
  static constexpr RawRegister kData{0x4002'3000};
  static constexpr RawRegister kControl{0x4002'3008};
  static constexpr std::uint32_t kRestart = 1;
};

}  // namespace dseg::chip
