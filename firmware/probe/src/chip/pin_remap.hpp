#pragma once

namespace dseg::chip {

/// Moves peripherals' signals to other pins than their usual ones.
class PinRemap {
 public:
  /// USART1's second set of pins: it receives on PA8. It would send on PB15, and with flow
  /// control on it would watch PA5, so whoever uses it leaves both off where the board has other
  /// signals there.
  static void use_usart1_second_pins();
};

}  // namespace dseg::chip
