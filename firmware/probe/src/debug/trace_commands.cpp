#include "debug/trace_commands.hpp"

#include <algorithm>
#include <utility>

namespace dseg::debug {
namespace {

using core::ByteReader;
using core::ByteWriter;

constexpr std::uint8_t kOk = 0x00;
constexpr std::uint8_t kError = 0xFF;

}  // namespace

bool TraceCommands::run(std::uint8_t id, ByteReader& request, ByteWriter& response) {
  switch (Command{id}) {
    case Command::Transport:
      set_transport(request, response);
      return true;
    case Command::Mode:
      set_mode(request, response);
      return true;
    case Command::Baudrate:
      set_rate(request, response);
      return true;
    case Command::Control:
      control(request, response);
      return true;
    case Command::Status:
      status(response);
      return true;
    case Command::Data:
      data(request, response);
      return true;
    case Command::ExtendedStatus:
      extended_status(request, response);
      return true;
  }
  return false;
}

void TraceCommands::set_transport(ByteReader& request, ByteWriter& response) {
  const std::uint8_t transport = request.u8();
  if (!request.ok()) {
    return;
  }
  const bool known = transport <= std::to_underlying(Trace::Transport::Endpoint);
  if (known) {
    trace_.set_transport(Trace::Transport{transport});
  }
  response.u8(known ? kOk : kError);
}

void TraceCommands::set_mode(ByteReader& request, ByteWriter& response) {
  constexpr std::uint8_t kOff = 0;
  constexpr std::uint8_t kUart = 1;
  const std::uint8_t mode = request.u8();
  if (!request.ok()) {
    return;
  }
  // The third mode, Manchester encoding, needs a timer to measure the pulses.
  if (mode != kUart) {
    trace_.stop();
  }
  response.u8(mode == kOff || mode == kUart ? kOk : kError);
}

void TraceCommands::set_rate(ByteReader& request, ByteWriter& response) {
  constexpr std::uint32_t kNotPossible = 0;
  const std::uint32_t hz = request.u32();
  if (!request.ok()) {
    return;
  }
  response.u32(trace_.set_rate(hz).value_or(kNotPossible));
}

void TraceCommands::control(ByteReader& request, ByteWriter& response) {
  const bool start = request.u8() != 0;
  if (!request.ok()) {
    return;
  }
  if (start) {
    trace_.start();
  } else {
    trace_.stop();
  }
  response.u8(kOk);
}

void TraceCommands::status(ByteWriter& response) {
  const std::size_t unread = trace_.unread();
  response.u8(take_status());
  response.u32(static_cast<std::uint32_t>(unread));
}

void TraceCommands::data(ByteReader& request, ByteWriter& response) {
  const std::size_t wanted = request.u16();
  if (!request.ok()) {
    return;
  }
  ByteWriter header{response.reserve(3)};
  const std::size_t room = std::min({wanted, response.space(), trace_.unread()});
  const auto bytes = trace_.read(response.reserve(room));
  header.u8(take_status());
  header.u16(static_cast<std::uint16_t>(bytes.size()));
  response.rewind(response.size() - room + bytes.size());
}

void TraceCommands::extended_status(ByteReader& request, ByteWriter& response) {
  // The host picks what it wants to know. The third choice, a time stamp, comes only from probes
  // that announce a clock for it.
  constexpr std::uint8_t kStatus = 1U << 0;
  constexpr std::uint8_t kCount = 1U << 1;
  const std::uint8_t wanted = request.u8();
  if (!request.ok()) {
    return;
  }
  const std::size_t unread = trace_.unread();
  if ((wanted & kStatus) != 0) {
    response.u8(take_status());
  }
  if ((wanted & kCount) != 0) {
    response.u32(static_cast<std::uint32_t>(unread));
  }
}

std::uint8_t TraceCommands::take_status() {
  unsigned bits = 0;
  bits |= trace_.running() ? 1U << 0 : 0;
  bits |= trace_.take_overrun() ? 1U << 7 : 0;
  return static_cast<std::uint8_t>(bits);
}

}  // namespace dseg::debug
