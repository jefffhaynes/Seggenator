#include "simulator/delayed_line.hpp"

#include <algorithm>
#include <ranges>

namespace dseg::simulator {

void DelayedLine::change(bool level, double arrival) {
  if (level == (changes_.empty() ? before_ : changes_.back().level)) {
    return;
  }
  // Nobody looks back further than this many changes.
  constexpr std::size_t kMemory = 16;
  if (changes_.size() == kMemory) {
    before_ = changes_.front().level;
    changes_.pop_front();
  }
  changes_.push_back({.level = level, .arrival = arrival});
}

bool DelayedLine::level(double now) const {
  for (const Change& change : changes_ | std::views::reverse) {
    if (change.arrival <= now) {
      return change.level;
    }
  }
  return before_;
}

bool DelayedLine::sample(double from, double until) {
  const bool steady = std::ranges::none_of(changes_, [&](const Change& change) {
    return change.arrival > from && change.arrival < until;
  });
  if (steady) {
    return level(until);
  }
  last_guess_ = !last_guess_;
  return last_guess_;
}

}  // namespace dseg::simulator
