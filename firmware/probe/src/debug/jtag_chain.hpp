#pragma once

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <numeric>
#include <span>

namespace dseg::debug {

/// The devices on a JTAG scan chain, as the host describes them, and which one it is debugging.
/// Device 0 is the one nearest TDO, whose bits come out first.
class JtagChain {
 public:
  static constexpr std::size_t kMaxDevices = 8;
  static constexpr std::uint8_t kMaxInstructionLength = 64;

  /// Describes the chain by each device's instruction register length, and selects device 0.
  /// False, and no change, if there are no devices, too many, or one with an impossible length.
  [[nodiscard]] constexpr bool configure(std::span<const std::uint8_t> instruction_lengths) {
    const auto possible = [](std::uint8_t length) {
      return length > 0 && length <= kMaxInstructionLength;
    };
    if (instruction_lengths.empty() || instruction_lengths.size() > kMaxDevices ||
        !std::ranges::all_of(instruction_lengths, possible)) {
      return false;
    }
    std::ranges::copy(instruction_lengths, lengths_.begin());
    count_ = instruction_lengths.size();
    selected_ = 0;
    return true;
  }

  /// False, and no change, if the chain has no such device.
  [[nodiscard]] constexpr bool select(std::size_t device) {
    if (device >= count_) {
      return false;
    }
    selected_ = device;
    return true;
  }

  /// The selected device's instruction register length.
  [[nodiscard]] constexpr unsigned instruction_length() const { return lengths_[selected_]; }

  /// Devices between the selected one and TDO, and between it and TDI. Each holds one bit of a
  /// data scan while it is in BYPASS.
  [[nodiscard]] constexpr unsigned devices_before() const {
    return static_cast<unsigned>(selected_);
  }
  [[nodiscard]] constexpr unsigned devices_after() const {
    return static_cast<unsigned>(devices().size() - selected_ - 1);
  }

  /// The instruction bits of those devices.
  [[nodiscard]] constexpr unsigned instruction_bits_before() const {
    return sum(devices().first(selected_));
  }
  [[nodiscard]] constexpr unsigned instruction_bits_after() const {
    return sum(devices().subspan(selected_ + 1));
  }

 private:
  [[nodiscard]] constexpr std::span<const std::uint8_t> devices() const {
    return std::span{lengths_}.first(count_);
  }

  [[nodiscard]] static constexpr unsigned sum(std::span<const std::uint8_t> lengths) {
    return std::accumulate(lengths.begin(), lengths.end(), 0U);
  }

  /// Until the host describes the chain, it is one Arm debug port.
  static constexpr std::uint8_t kArmInstructionLength = 4;
  std::array<std::uint8_t, kMaxDevices> lengths_{kArmInstructionLength};
  std::size_t count_ = 1;
  std::size_t selected_ = 0;
};

}  // namespace dseg::debug
