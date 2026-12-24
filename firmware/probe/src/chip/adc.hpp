#pragma once

#include <cstdint>
#include <optional>

namespace dseg::chip {

/// The analog-to-digital converter ADC1, running. It measures one channel at a time when asked.
class Adc {
 public:
  /// The inputs in use, by channel number.
  enum class Channel : std::uint8_t {
    TargetSupply = 4,        ///< PA4
    TargetReset = 12,        ///< PC2
    InternalReference = 17,  ///< The chip's own reference voltage.
  };

  static constexpr std::uint32_t kFullScale = 4'095;
  /// The internal reference's typical voltage.
  static constexpr std::uint32_t kReferenceMillivolts = 1'200;

  /// Turns the converter on and calibrates it. Nothing if it does not respond.
  [[nodiscard]] static std::optional<Adc> start();

  /// Measures a channel, as a fraction of the converter's supply: 0 to `kFullScale`. Takes 21 us.
  /// Nothing if the converter does not finish.
  [[nodiscard]] std::optional<std::uint32_t> read(Channel channel) const;

 private:
  explicit constexpr Adc(std::int32_t correction) : correction_{correction} {}

  /// Calibrates once and returns what a reading of half the supply is off by.
  [[nodiscard]] static std::optional<std::int32_t> calibrate();

  /// What to add to every reading. The converter finds its own offset but leaves applying it to
  /// the program.
  std::int32_t correction_;
};

}  // namespace dseg::chip
