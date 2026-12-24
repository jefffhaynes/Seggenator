#include "debug/trace_commands.hpp"

#include <algorithm>
#include <utility>

namespace dseg::debug {
namespace {

using core::ByteReader;
using core::ByteWriter;

}  // namespace

DapOutcome TraceCommands::run(std::uint8_t id, ByteReader& request, ByteWriter& response) {
  switch (Command{id}) {
    case Command::Transport:
      return set_transport(request);
    case Command::Mode:
      return set_mode(request);
    case Command::Baudrate:
      return set_rate(request, response);
    case Command::Control:
      return control(request);
    case Command::Status:
      return status(response);
    case Command::Data:
      return data(request, response);
    case Command::ExtendedStatus:
      return extended_status(request, response);
  }
  return DapOutcome::Unknown;
}

DapOutcome TraceCommands::set_transport(ByteReader& request) {
  const std::uint8_t transport = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  const bool known = transport <= std::to_underlying(Trace::Transport::Endpoint);
  if (known) {
    trace_.set_transport(Trace::Transport{transport});
  }
  return known ? DapOutcome::Ok : DapOutcome::Error;
}

DapOutcome TraceCommands::set_mode(ByteReader& request) {
  constexpr std::uint8_t kOff = 0;
  constexpr std::uint8_t kUart = 1;
  const std::uint8_t mode = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  // The third mode, Manchester encoding, needs a timer to measure the pulses.
  if (mode != kUart) {
    trace_.stop();
  }
  return mode == kOff || mode == kUart ? DapOutcome::Ok : DapOutcome::Error;
}

DapOutcome TraceCommands::set_rate(ByteReader& request, ByteWriter& response) {
  constexpr std::uint32_t kNotPossible = 0;
  const std::uint32_t hz = request.u32();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  response.u32(trace_.set_rate(hz).value_or(kNotPossible));
  return DapOutcome::Answered;
}

DapOutcome TraceCommands::control(ByteReader& request) {
  const bool start = request.u8() != 0;
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  if (start) {
    trace_.start();
  } else {
    trace_.stop();
  }
  return DapOutcome::Ok;
}

DapOutcome TraceCommands::status(ByteWriter& response) {
  const std::size_t unread = trace_.unread();
  response.u8(take_status());
  response.u32(static_cast<std::uint32_t>(unread));
  return DapOutcome::Answered;
}

DapOutcome TraceCommands::data(ByteReader& request, ByteWriter& response) {
  const std::size_t wanted = request.u16();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  ByteWriter header{response.reserve(3)};
  const std::size_t room = std::min({wanted, response.space(), trace_.unread()});
  const auto bytes = trace_.read(response.reserve(room));
  header.u8(take_status());
  header.u16(static_cast<std::uint16_t>(bytes.size()));
  response.rewind(response.size() - room + bytes.size());
  return DapOutcome::Answered;
}

DapOutcome TraceCommands::extended_status(ByteReader& request, ByteWriter& response) {
  // The host picks what it wants to know. The third choice, a time stamp, comes only from probes
  // that announce a clock for it.
  constexpr std::uint8_t kStatus = 1U << 0;
  constexpr std::uint8_t kCount = 1U << 1;
  const std::uint8_t wanted = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  const std::size_t unread = trace_.unread();
  if ((wanted & kStatus) != 0) {
    response.u8(take_status());
  }
  if ((wanted & kCount) != 0) {
    response.u32(static_cast<std::uint32_t>(unread));
  }
  return DapOutcome::Answered;
}

std::uint8_t TraceCommands::take_status() {
  unsigned bits = 0;
  bits |= trace_.running() ? 1U << 0 : 0;
  bits |= trace_.take_overrun() ? 1U << 7 : 0;
  return static_cast<std::uint8_t>(bits);
}

}  // namespace dseg::debug
