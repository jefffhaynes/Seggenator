#include "chip/uart.hpp"

#include <bit>

namespace dseg::chip {
namespace {

struct Control {
  std::uint32_t send_break : 1;
  std::uint32_t mute : 1;
  std::uint32_t receive : 1;
  std::uint32_t send : 1;
  std::uint32_t interrupts : 5;
  std::uint32_t odd_parity : 1;
  std::uint32_t parity : 1;
  std::uint32_t wake_by_address : 1;
  std::uint32_t nine_bits : 1;
  std::uint32_t enable : 1;
  std::uint32_t reserved_14 : 18;
};

struct Control2 {
  std::uint32_t other_modes : 12;
  /// 0 for one stop bit, 2 for two.
  std::uint32_t stop_bits : 2;
  std::uint32_t local_network : 1;
  std::uint32_t reserved_15 : 17;
};

struct Control3 {
  std::uint32_t error_interrupt : 1;
  std::uint32_t other_modes : 5;
  std::uint32_t receive_by_dma : 1;
  std::uint32_t send_by_dma : 1;
  std::uint32_t request_to_send : 1;
  std::uint32_t clear_to_send : 1;
  std::uint32_t reserved_10 : 22;
};

}  // namespace

void Uart::start(Rate rate, Direction direction) const {
  peripheral_.enable();
  set_rate(rate);
  control3_.write(std::bit_cast<std::uint32_t>(Control3{
      .error_interrupt = 0,
      .other_modes = 0,
      .receive_by_dma = 1,
      .send_by_dma = direction == Direction::Both ? 1U : 0U,
      .request_to_send = 0,
      .clear_to_send = 0,
      .reserved_10 = 0,
  }));
  set_frame({}, direction);
}

void Uart::set_frame(const Frame& frame, Direction direction) const {
  const bool has_parity = frame.parity != Parity::None;
  control2_.write(std::bit_cast<std::uint32_t>(Control2{
      .other_modes = 0,
      .stop_bits = frame.stop_bits == StopBits::Two ? 2U : 0U,
      .local_network = 0,
      .reserved_15 = 0,
  }));
  control_.write(std::bit_cast<std::uint32_t>(Control{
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
  }));
}

void Uart::expect_bytes() const {
  // The flags that can be cleared are cleared by writing 0. Writing 1 leaves them alone.
  constexpr std::uint32_t kAllButSent = ~(1U << 6);
  status_.write(std::bit_cast<Status>(kAllButSent));
}

void Uart::stop() const { peripheral_.reset(); }

}  // namespace dseg::chip
