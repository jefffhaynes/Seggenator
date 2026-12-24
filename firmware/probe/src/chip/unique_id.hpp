#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <string_view>

#include "chip/register.hpp"

namespace dseg::chip {

/// The 96-bit number each chip is made with, as 24 hexadecimal digits: the probe's serial
/// number. The manual promises that no two chips share the whole of it, and nothing about its
/// parts.
///
/// It lies in flash that the chip reads at half of the core's clock, and at 60 MHz at most. Create
/// this while the core runs at 120 MHz or less.
class UniqueId {
 public:
  static constexpr std::size_t kDigits = 24;

  UniqueId() {
    constexpr std::string_view kDigitSet = "0123456789ABCDEF";
    constexpr std::uint32_t kFirstWord = 0x1FFF'F7E8;
    std::size_t position = 0;
    for (std::uint32_t offset = 0; offset < 12; offset += 4) {
      const std::uint32_t word = RawRegister{kFirstWord + offset}.read();
      for (unsigned shift = 32; shift > 0; shift -= 4) {
        digits_[position++] = kDigitSet[(word >> (shift - 4)) & 0xF];
      }
    }
  }

  [[nodiscard]] std::string_view text() const { return {digits_.data(), digits_.size()}; }

 private:
  std::array<char, kDigits> digits_{};
};

}  // namespace dseg::chip
