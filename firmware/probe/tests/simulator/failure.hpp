#pragma once

#include <cstdint>
#include <stdexcept>

namespace dseg::simulator {

/// The firmware did something that the real hardware would not forgive.
class Failure : public std::runtime_error {
 public:
  using std::runtime_error::runtime_error;
};

/// The firmware reset the chip. Thrown because on a PC the code that asked for it has to stop.
class ChipReset : public std::runtime_error {
 public:
  ChipReset() : std::runtime_error{"the firmware reset the chip"} {}
};

/// The firmware has left for the program at `address`.
class ProgramStarted : public std::runtime_error {
 public:
  explicit ProgramStarted(std::uint32_t address)
      : std::runtime_error{"the firmware started another program"}, address_{address} {}

  [[nodiscard]] std::uint32_t address() const { return address_; }

 private:
  std::uint32_t address_;
};

/// The power failed, as the test asked for.
class PowerCut : public std::runtime_error {
 public:
  PowerCut() : std::runtime_error{"the power failed"} {}
};

}  // namespace dseg::simulator
