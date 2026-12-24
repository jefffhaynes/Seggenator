#pragma once

#include <cstdint>

namespace dseg::simulator {

/// A peripheral that has a block of registers to itself. `offset` counts from the block's start,
/// and `now` is the time in core clock cycles.
class RegisterBlock {
 public:
  RegisterBlock() = default;
  RegisterBlock(const RegisterBlock&) = delete;
  RegisterBlock& operator=(const RegisterBlock&) = delete;
  virtual ~RegisterBlock() = default;

  virtual std::uint32_t read(std::uint32_t offset, std::uint64_t now) = 0;
  virtual void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) = 0;

  /// The clock controller has reset the peripheral.
  virtual void reset() = 0;
  /// Whether the program would find the registers as a reset leaves them.
  [[nodiscard]] virtual bool as_after_reset() const = 0;
};

}  // namespace dseg::simulator
