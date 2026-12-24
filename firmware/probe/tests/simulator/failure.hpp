#pragma once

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

}  // namespace dseg::simulator
