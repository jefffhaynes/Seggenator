#pragma once

#include <array>
#include <cstdint>
#include <optional>

#include "simulator/memory_map.hpp"
#include "simulator/register_block.hpp"

namespace dseg::simulator {

/// One of the chip's DMA controllers, moving single bytes. Channels count from 1.
class DmaModel final : public RegisterBlock {
 public:
  /// `memory` has to outlive this object.
  explicit DmaModel(MemoryMap& memory) : memory_{memory} {}

  std::uint32_t read(std::uint32_t offset, std::uint64_t now) override;
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now) override;
  void reset() override;
  [[nodiscard]] bool as_after_reset() const override {
    return flags_ == 0 && channels_ == std::array<Channel, kChannels>{};
  }

  /// A peripheral has received `byte` in its register at `source`. False if the channel does not
  /// take it.
  [[nodiscard]] bool store(unsigned channel, std::uint32_t source, std::uint8_t byte);

  /// Whether the channel has a byte for a peripheral.
  [[nodiscard]] bool has_byte(unsigned channel) const;
  /// Takes it, for the peripheral's register at `destination`.
  [[nodiscard]] std::uint8_t fetch(unsigned channel, std::uint32_t destination);

  /// Whether any channel has reached its end. Without that, none asks for its interrupt.
  [[nodiscard]] bool any_completed() const { return (flags_ & kAllCompleted) != 0; }
  /// Whether the channel asks for its interrupt.
  [[nodiscard]] bool interrupts(unsigned channel) const;

 private:
  static constexpr unsigned kChannels = 7;
  /// Each channel has four flags, of which this is the second.
  static constexpr std::uint32_t kAllCompleted = 0x0222'2222;

  struct Channel {
    std::uint32_t configuration = 0;
    std::uint32_t count = 0;
    std::uint32_t peripheral_address = 0;
    std::uint32_t memory_address = 0;
    /// Where the channel is in its memory, and how much there is.
    std::uint32_t position = 0;
    std::uint32_t length = 0;

    bool operator==(const Channel&) const = default;
  };

  void configure(Channel& channel, std::uint32_t value);
  /// Moves on after a byte.
  void advance(unsigned number);
  [[nodiscard]] bool flag(unsigned channel, std::uint32_t bit) const;

  MemoryMap& memory_;
  std::array<Channel, kChannels> channels_{};
  std::uint32_t flags_ = 0;
};

}  // namespace dseg::simulator
