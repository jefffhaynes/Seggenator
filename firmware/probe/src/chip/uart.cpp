#include "chip/uart.hpp"

namespace dseg::chip {

void Uart::start(Rate rate, Direction direction) const {
  peripheral_.enable();
  set_rate(rate);
  control3_.write({
      .error_interrupt = 0,
      .other_modes = 0,
      .receive_by_dma = 1,
      .send_by_dma = direction == Direction::Both ? 1U : 0U,
      .request_to_send = 0,
      .clear_to_send = 0,
      .reserved_10 = 0,
  });
  set_frame({}, direction);
}

void Uart::set_frame(const Frame& frame, Direction direction) const {
  const bool has_parity = frame.parity != Parity::None;
  control2_.write({
      .other_modes = 0,
      .stop_bits = frame.stop_bits == StopBits::Two ? 2U : 0U,
      .local_network = 0,
      .reserved_15 = 0,
  });
  control_.write({
      .send_break = 0,
      .mute = 0,
      .receive = 1,
      .send = direction == Direction::Both ? 1U : 0U,
      .interrupts = 0,
      .odd_parity = frame.parity == Parity::Odd ? 1U : 0U,
      .parity = has_parity ? 1U : 0U,
      .wake_by_address = 0,
      // The parity bit counts as a data bit.
      .nine_bits = has_parity ? 1U : 0U,
      .enable = 1,
      .reserved_14 = 0,
  });
}

void Uart::expect_bytes() const {
  // The flags that can be cleared are cleared by writing 0. Writing 1 leaves them alone.
  status_.write({
      .parity_error = 0,
      .framing_error = 0,
      .noise = 0,
      .overrun = 0,
      .line_idle = 0,
      .received = 1,
      .sent = 0,
      .transmit_empty = 0,
      .line_break = 1,
      .clear_to_send_changed = 1,
      .reserved_10 = 0,
  });
}

void Uart::stop() const { peripheral_.reset(); }

}  // namespace dseg::chip
