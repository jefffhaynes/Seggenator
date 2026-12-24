#include "chip/dma.hpp"

#include <array>
#include <atomic>
#include <utility>

#include "chip/interrupt_lock.hpp"
#include "platform.hpp"

namespace dseg::chip {
namespace {

/// How often each channel has filled its ring.
class Laps {
 public:
  [[nodiscard]] static std::atomic<std::uint32_t>& of(DmaUse use) {
    return platform::PerChip<Laps>::object.counts_[std::to_underlying(use)];
  }

 private:
  std::array<std::atomic<std::uint32_t>, std::to_underlying(DmaUse::Count)> counts_{};
};

}  // namespace

void DmaChannel::fill_ring(std::uint32_t source, std::span<std::uint8_t> ring) const {
  // Received bytes are lost if they wait too long; bytes to send are only late.
  constexpr std::uint32_t kHighPriority = 2;
  Configuration configuration = kStopped;
  configuration.interrupt_when_completed = 1;
  configuration.circular = 1;
  configuration.priority = kHighPriority;
  controller_.enable();
  stop();
  {
    // The last use of the channel may have completed a lap that its interrupt has not counted yet.
    const InterruptLock lock;
    clear_flags_.write(completed_flag_);
    Laps::of(use_).store(0, std::memory_order_relaxed);
  }
  start(configuration, source, platform::Bus::writable_address_of(ring), ring.size());
  interrupt_.enable();
}

std::uint32_t DmaChannel::stored(std::size_t ring_size) const {
  const auto size = static_cast<std::uint32_t>(ring_size);
  const InterruptLock lock;
  std::uint32_t laps = Laps::of(use_).load(std::memory_order_relaxed);
  std::size_t left = remaining();
  if (completed()) {
    // The channel has started a new lap, just now or while interrupts were masked, and the
    // interrupt that counts it has not run. The position may be from before that, so read it
    // again.
    ++laps;
    left = remaining();
  }
  return (laps * size) + (size - static_cast<std::uint32_t>(left));
}

void DmaChannel::handle_interrupt() const {
  if (completed()) {
    clear_flags_.write(completed_flag_);
    Laps::of(use_).fetch_add(1, std::memory_order_relaxed);
  }
}

void DmaChannel::send(std::span<const std::uint8_t> data, std::uint32_t destination) const {
  Configuration configuration = kStopped;
  configuration.from_memory = 1;
  controller_.enable();
  platform::Cpu::synchronize_memory();
  start(configuration, destination, platform::Bus::address_of(data), data.size());
}

void DmaChannel::start(Configuration configuration, std::uint32_t peripheral, std::uint32_t memory,
                       std::size_t length) const {
  // The addresses and the length may only change while the channel is off.
  configuration_.write(kStopped);
  peripheral_address_.write(peripheral);
  memory_address_.write(memory);
  count_.write(static_cast<std::uint32_t>(length));
  configuration.enable = 1;
  configuration_.write(configuration);
}

void DmaChannel::stop() const {
  // The interrupt stays on, so that a lap that has just been completed is still counted.
  configuration_.modify([](Configuration& configuration) { configuration.enable = 0; });
}

}  // namespace dseg::chip
