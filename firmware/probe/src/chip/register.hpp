/// Typed access to memory-mapped registers.

#pragma once

#include <bit>
#include <concepts>
#include <cstdint>
#include <type_traits>

#include "platform.hpp"

namespace dseg::chip {

/// One 32-bit register holding a `Value`: either a plain `std::uint32_t` or a struct of
/// bit-fields that names every bit, reserved ones included, so that the conversion to and from
/// the raw word is exact.
template <typename Value>
  requires(sizeof(Value) == sizeof(std::uint32_t) && std::is_trivially_copyable_v<Value>)
class Register {
 public:
  explicit constexpr Register(std::uint32_t address) : address_{address} {}

  [[nodiscard, gnu::always_inline]] Value read() const {
    return std::bit_cast<Value>(platform::Bus::read(address_));
  }

  [[gnu::always_inline]] void write(Value value) const {
    platform::Bus::write(address_, std::bit_cast<std::uint32_t>(value));
  }

  /// Reads the register, lets `change` alter the value, and writes it back.
  [[gnu::always_inline]] void modify(std::invocable<Value&> auto change) const {
    Value value = read();
    change(value);
    write(value);
  }

  bool operator==(const Register&) const = default;

 private:
  std::uint32_t address_;
};

using RawRegister = Register<std::uint32_t>;

}  // namespace dseg::chip
