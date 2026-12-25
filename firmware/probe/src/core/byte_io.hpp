/// Reading and writing packets field by field, little-endian, without going past their ends.

#pragma once

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <iterator>
#include <span>
#include <string_view>

namespace dseg::core {

/// Takes fields off the front of a packet.
///
/// A read past the end returns zeros and makes `ok()` false for good, so a command can read all
/// of its fields and check once, before it acts on any of them. Copying a reader is how to look
/// ahead.
class ByteReader {
 public:
  explicit constexpr ByteReader(std::span<const std::uint8_t> packet) : rest_{packet} {}

  [[nodiscard]] constexpr bool ok() const { return ok_; }
  [[nodiscard]] constexpr std::size_t remaining() const { return rest_.size(); }

  constexpr std::uint8_t u8() {
    const auto field = bytes(1);
    return ok_ ? field[0] : std::uint8_t{0};
  }

  constexpr std::uint16_t u16() { return static_cast<std::uint16_t>(little_endian(2)); }

  constexpr std::uint32_t u32() { return little_endian(4); }

  /// The next `count` bytes, or none if the packet does not have that many.
  constexpr std::span<const std::uint8_t> bytes(std::size_t count) {
    if (count > rest_.size()) {
      ok_ = false;
      rest_ = {};
      return {};
    }
    const auto field = rest_.first(count);
    rest_ = rest_.subspan(count);
    return field;
  }

 private:
  constexpr std::uint32_t little_endian(std::size_t count) {
    std::uint32_t value = 0;
    unsigned shift = 0;
    for (const std::uint8_t byte : bytes(count)) {
      value |= std::uint32_t{byte} << shift;
      shift += 8;
    }
    return value;
  }

  std::span<const std::uint8_t> rest_;
  bool ok_ = true;
};

/// Appends fields to a packet.
///
/// A field that does not fit is left out and makes `ok()` false for good. Whoever runs a command
/// checks `space()` first where the answer's length depends on the request.
class ByteWriter {
 public:
  explicit constexpr ByteWriter(std::span<std::uint8_t> packet) : packet_{packet} {}

  [[nodiscard]] constexpr bool ok() const { return ok_; }
  [[nodiscard]] constexpr std::size_t size() const { return size_; }
  [[nodiscard]] constexpr std::size_t space() const { return packet_.size() - size_; }

  constexpr void u8(std::uint8_t value) { little_endian(value, 1); }
  constexpr void u16(std::uint16_t value) { little_endian(value, 2); }
  constexpr void u32(std::uint32_t value) { little_endian(value, 4); }

  constexpr void bytes(std::span<const std::uint8_t> values) {
    // This has room for all of them or for none.
    const auto field = reserve(values.size());
    std::ranges::copy(values.first(field.size()), field.begin());
  }
  /// The characters, with nothing in front of them or after them.
  constexpr void text(std::string_view characters) {
    const auto field = reserve(characters.size());
    std::ranges::copy(characters.substr(0, field.size()), field.begin());
  }

  /// Makes room for `count` bytes to be filled in later, or for none if they do not fit.
  constexpr std::span<std::uint8_t> reserve(std::size_t count) {
    if (count > space()) {
      ok_ = false;
      return {};
    }
    const auto field = packet_.subspan(size_, count);
    size_ += count;
    return field;
  }

  /// Drops everything after the first `size` bytes.
  constexpr void rewind(std::size_t size) { size_ = std::min(size_, size); }

 private:
  constexpr void little_endian(std::uint32_t value, std::size_t count) {
    for (std::uint8_t& byte : reserve(count)) {
      byte = static_cast<std::uint8_t>(value);
      value >>= 8;
    }
  }

  std::span<std::uint8_t> packet_;
  std::size_t size_ = 0;
  bool ok_ = true;
};

}  // namespace dseg::core
