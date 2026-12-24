#pragma once

#include <cstdint>
#include <span>
#include <vector>

namespace dseg::simulator {

/// The addresses at which the chip's DMA finds the program's memory, which on a PC is anywhere.
class MemoryMap {
 public:
  /// Returns the address of `memory`: a new one, or the one it has.
  std::uint32_t address_of(std::span<const std::uint8_t> memory);
  /// The same for memory that DMA may write to.
  std::uint32_t writable_address_of(std::span<std::uint8_t> memory);

  // What DMA does. Both throw if the program has not given out the address for that.
  [[nodiscard]] std::uint8_t load(std::uint32_t address) const;
  void store(std::uint32_t address, std::uint8_t byte);

 private:
  struct Region {
    std::span<const std::uint8_t> readable;
    std::span<std::uint8_t> writable;
  };

  static constexpr std::uint32_t kFirstAddress = 0x2000'0000;
  /// More than DMA can move in one go, so that running past a region's end never ends in another.
  static constexpr std::uint32_t kSpacing = 0x1'0000;

  /// The region that starts where `memory` does. Creates it if there is none.
  std::uint32_t find_or_add(std::span<const std::uint8_t> memory);

  std::vector<Region> regions_;
};

}  // namespace dseg::simulator
