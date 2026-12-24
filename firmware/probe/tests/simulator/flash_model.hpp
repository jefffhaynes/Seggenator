#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <set>
#include <span>
#include <vector>

namespace dseg::simulator {

/// The chip's flash, its option bytes and the controller that changes them, as the CH32FV2x_V3x
/// reference manual (chapter 32) has them.
///
/// Whatever the manual forbids or leaves open throws `Failure`: a wrong key, a register written
/// while locked or busy, two operations at once, a page that is not erased, or not filled, before
/// it is programmed.
class FlashModel {
 public:
  static constexpr std::uint32_t kSize = 128 * 1024;
  static constexpr std::uint32_t kErased = 0xE339'E339;

  /// Erased, with the option bytes as from the factory.
  FlashModel();

  [[nodiscard]] std::uint32_t read(std::uint32_t offset) const;
  /// A word written to flash itself, which loads the controller's page buffer.
  void write(std::uint32_t offset, std::uint32_t value, std::uint64_t now);
  [[nodiscard]] std::uint32_t read_register(std::uint32_t offset, std::uint64_t now) const;
  void write_register(std::uint32_t offset, std::uint32_t value, std::uint64_t now);
  [[nodiscard]] std::uint32_t read_option(std::uint32_t offset) const;
  void write_option(std::uint32_t offset, std::uint16_t value, std::uint64_t now);

  /// Whether the last register write started an erasure or a programming.
  [[nodiscard]] bool busy(std::uint64_t now) const { return now < busy_until_; }

  /// What a reset does: loads the option bytes, and locks the controller.
  void reset();

  // For tests.

  /// Puts `image` at `address` as a programmer on the test pads does.
  void load(std::uint32_t address, std::span<const std::uint8_t> image);
  /// Flips one bit.
  void corrupt(std::uint32_t address) { memory_.at(address / 4) ^= 1; }
  /// Which half of its sector or page an operation has dealt with when the power fails.
  enum class Cut : std::uint8_t { BeginningDone, EndDone };
  /// The power fails during the operation after the next `operations`.
  void cut_power_after(unsigned operations, Cut cut) {
    operations_left_ = operations;
    cut_ = cut;
  }
  /// No operation ends any more.
  void break_down() { broken_ = true; }
  void set_option(std::size_t index, std::uint8_t value);
  [[nodiscard]] std::uint8_t option(std::size_t index) const;
  /// Option bytes have a complement next to them.
  [[nodiscard]] bool options_match() const;
  [[nodiscard]] unsigned operations() const { return operations_; }

 private:
  static constexpr std::uint32_t kPageWords = 64;
  static constexpr std::size_t kOptions = 8;

  void start_erasure(std::uint64_t now);
  void start_programming(std::uint64_t now);
  /// Counts an operation, and returns whether the power stays on for all of it.
  [[nodiscard]] bool powered();
  /// The part of `block` that the operation gets to: all of it, or half if the power fails.
  template <typename Word>
  [[nodiscard]] std::span<Word> reached(std::span<Word> block, bool whole) const {
    const std::size_t half = block.size() / 2;
    if (whole) {
      return block;
    }
    return cut_ == Cut::BeginningDone ? block.first(half) : block.last(half);
  }
  void begin(std::uint64_t now, std::uint64_t milliseconds);
  [[nodiscard]] bool writable(std::uint32_t offset) const;

  std::vector<std::uint32_t> memory_;
  /// Half-words: the byte, under its complement.
  std::array<std::uint16_t, kOptions> options_{};

  std::uint32_t loaded_options_ = 0;
  std::uint32_t loaded_protection_ = 0;
  std::uint32_t control_ = 0;
  std::uint32_t status_ = 0;
  std::uint32_t address_ = 0;
  /// The key register that has had its first key, by offset.
  std::optional<std::uint32_t> half_open_;

  std::optional<std::uint32_t> page_;
  std::set<std::uint32_t> loaded_words_;
  std::array<std::uint32_t, kPageWords> page_buffer_{};

  std::uint64_t busy_until_ = 0;
  std::uint64_t word_busy_until_ = 0;
  unsigned operations_ = 0;
  std::optional<unsigned> operations_left_;
  Cut cut_ = Cut::BeginningDone;
  bool broken_ = false;
};

}  // namespace dseg::simulator
