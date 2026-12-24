#pragma once

#include <cstdint>

#include "platform.hpp"

namespace dseg::chip {

/// Keeps interrupts masked for as long as it lives. Locks nest.
class [[nodiscard]] InterruptLock {
 public:
  [[gnu::always_inline]] InterruptLock() : previous_{platform::Cpu::mask_interrupts()} {}
  [[gnu::always_inline]] ~InterruptLock() { platform::Cpu::restore_interrupts(previous_); }
  InterruptLock(const InterruptLock&) = delete;
  InterruptLock& operator=(const InterruptLock&) = delete;

 private:
  std::uint32_t previous_;
};

}  // namespace dseg::chip
