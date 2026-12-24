#include "chip/receive_ring.hpp"

#include <algorithm>
#include <utility>

#include "platform.hpp"

namespace dseg::chip {

void ReceiveRing::start(std::uint32_t source) {
  channel_.fill_ring(source, storage_);
  read_ = 0;
  started_ = true;
  overrun_ = false;
}

std::size_t ReceiveRing::unread() {
  if (!started_) {
    return 0;
  }
  const std::uint32_t stored = channel_.stored(storage_.size());
  if (stored - read_ > storage_.size()) {
    read_ = stored;
    overrun_ = true;
  }
  return stored - read_;
}

std::span<std::uint8_t> ReceiveRing::read(std::span<std::uint8_t> out) {
  const auto bytes = out.first(std::min(out.size(), unread()));
  platform::Cpu::synchronize_memory();
  const std::size_t front = read_ % storage_.size();
  const std::size_t until_end = std::min(bytes.size(), storage_.size() - front);
  std::ranges::copy(storage_.subspan(front, until_end), bytes.begin());
  std::ranges::copy(storage_.first(bytes.size() - until_end), bytes.subspan(until_end).begin());
  // New bytes may have overwritten the old ones while they were being copied.
  if (unread() < bytes.size()) {
    return {};
  }
  read_ += static_cast<std::uint32_t>(bytes.size());
  return bytes;
}

bool ReceiveRing::take_overrun() { return std::exchange(overrun_, false); }

}  // namespace dseg::chip
