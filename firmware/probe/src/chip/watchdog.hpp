#pragma once

#include <chrono>

namespace dseg::chip {

/// The independent watchdog: resets the chip unless it is fed in time, whatever the program is
/// doing. It has its own oscillator and, once started, only a reset stops it.
///
/// It is set for 2 s at the oscillator's nominal 40 kHz. That oscillator is a rough one, so the
/// firmware must never go longer than `kLongestSilence` without feeding it.
///
/// The main loop feeds it on each pass. Work that can outlast `kLongestSilence` feeds it as it
/// goes, and only between steps that are each bounded, so that a hang still ends in a reset.
class Watchdog {
 public:
  static constexpr std::chrono::milliseconds kLongestSilence{1'000};

  static void start();
  static void feed();
};

}  // namespace dseg::chip
