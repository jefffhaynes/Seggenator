#pragma once

#include <concepts>
#include <cstdint>

#include "chip/flash.hpp"
#include "chip/interrupt_lock.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

/// The flash controller, unlocked for as long as the object lives.
///
/// Its registers must not be written while it is busy, and the manual does not say that other
/// peripherals' may be, so interrupts stay masked too. A controller that stays busy for longer than
/// anything it does can take is left alone from then on: nothing but a reset helps it.
class FlashController {
 public:
  struct Control {
    std::uint32_t program_half_word : 1;
    std::uint32_t erase_sector : 1;
    std::uint32_t erase_chip : 1;
    std::uint32_t reserved_3 : 1;
    std::uint32_t program_options : 1;
    std::uint32_t erase_options : 1;
    std::uint32_t start : 1;
    std::uint32_t locked : 1;
    std::uint32_t reserved_8 : 1;
    std::uint32_t options_unlocked : 1;
    std::uint32_t error_interrupt : 1;
    std::uint32_t reserved_11 : 1;
    std::uint32_t done_interrupt : 1;
    std::uint32_t reserved_13 : 2;
    std::uint32_t page_mode_locked : 1;
    std::uint32_t program_page : 1;
    std::uint32_t erase_page : 1;
    std::uint32_t erase_32k : 1;
    std::uint32_t erase_64k : 1;
    std::uint32_t reserved_20 : 1;
    std::uint32_t start_page : 1;
    std::uint32_t leave_enhanced_read : 1;
    std::uint32_t reserved_23 : 1;
    std::uint32_t enhanced_read : 1;
    /// Set, the flash runs from the core clock; clear, from half of it.
    std::uint32_t full_access_clock : 1;
    std::uint32_t reserved_26 : 6;
  };

  FlashController();
  ~FlashController();
  FlashController(const FlashController&) = delete;
  FlashController& operator=(const FlashController&) = delete;

  /// Whether the controller is at work and took the keys. Nothing else here does anything if not.
  [[nodiscard]] bool unlocked() const;
  /// The option bytes have a lock of their own. Returns whether it opened.
  [[nodiscard]] bool unlock_options();

  void change(std::invocable<Control&> auto how) {
    if (usable_) {
      kControl.modify(how);
    }
  }
  void set_address(std::uint32_t address);

  /// Waits until an erasure or a programming is over, and returns how it went.
  [[nodiscard]] Flash::Result finish();
  /// Waits until the controller can take the next word of a page.
  [[nodiscard]] Flash::Result accept_word();

 private:
  static constexpr Register<Control> kControl{0x4002'2010};

  [[nodiscard]] Flash::Result wait_until(std::predicate auto ready);

  InterruptLock interrupts_;
  bool usable_;
};

}  // namespace dseg::chip
