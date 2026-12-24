#pragma once

#include <array>
#include <bit>
#include <cstddef>
#include <cstdint>
#include <span>

#include "chip/dma.hpp"

namespace dseg::chip {

/// What a peripheral has received, kept by DMA until the program has time for it.
///
/// Bytes are lost if the program stays away for longer than the ring takes to fill. `read` and
/// `unread` notice that. They then drop everything the ring holds, because where the old bytes end
/// keeps moving while new ones arrive, and `take_overrun` tells.
class ReceiveRing {
 public:
  /// `storage` has to outlive this object. Its size is a power of two, because positions in it are
  /// counts of bytes modulo that size, and stay right when a count wraps only if 2^32 is a
  /// multiple.
  template <std::size_t kSize>
    requires(std::has_single_bit(kSize) && kSize <= DmaChannel::kMaxLength)
  constexpr ReceiveRing(const DmaChannel& channel, std::array<std::uint8_t, kSize>& storage)
      : channel_{channel}, storage_{storage} {}

  /// Forgets everything and starts storing what arrives in the register at `source`.
  void start(std::uint32_t source);
  /// Stops storing. What is there stays readable.
  void stop() { channel_.stop(); }
  /// Forgets it. Only after `stop`.
  void clear() { started_ = false; }

  /// How many bytes wait to be read.
  [[nodiscard]] std::size_t unread();

  /// Moves the oldest bytes to `out`, as many as there are and fit, and returns the part of `out`
  /// that holds them.
  [[nodiscard]] std::span<std::uint8_t> read(std::span<std::uint8_t> out);

  /// Whether bytes have been lost since the last call.
  [[nodiscard]] bool take_overrun();

 private:
  DmaChannel channel_;
  std::span<std::uint8_t> storage_;
  /// Bytes read or dropped since `start`. Wraps as `DmaChannel::stored` does, so that the
  /// difference is right.
  std::uint32_t read_ = 0;
  bool started_ = false;
  bool overrun_ = false;
};

}  // namespace dseg::chip
