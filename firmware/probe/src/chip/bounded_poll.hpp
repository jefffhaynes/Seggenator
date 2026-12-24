#pragma once

#include <concepts>
#include <cstdint>

namespace dseg::chip {

/// Waiting for hardware that may never answer, where `Deadline` cannot serve: before the clock
/// runs, or where reading it would take longer than the wait. Gives up after `kPolls` tries.
template <std::uint32_t kPolls>
class BoundedPoll {
 public:
  /// Returns whether `ready` became true in time.
  [[nodiscard, gnu::always_inline]] static bool until(std::predicate auto ready) {
    for (std::uint32_t poll = 0; poll < kPolls; ++poll) {
      if (ready()) {
        return true;
      }
    }
    return false;
  }
};

}  // namespace dseg::chip
