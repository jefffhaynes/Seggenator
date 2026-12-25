#include "debug/native_protocol.hpp"

#include <algorithm>
#include <utility>

#include "board/identity.hpp"

namespace dseg::debug {
namespace {

using core::ByteReader;
using core::ByteWriter;

constexpr std::uint8_t kVersion = 1;

}  // namespace

std::size_t NativeProtocol::frame_length(std::span<const std::uint8_t> header) {
  constexpr std::size_t kPayloadLengthOffset = 6;
  if (header.size() < kHeaderLength) {
    return 0;
  }
  return kHeaderLength + ByteReader{header.subspan(kPayloadLengthOffset)}.u16();
}

std::size_t NativeProtocol::handle(std::span<const std::uint8_t> frame,
                                   std::span<std::uint8_t> response) {
  ByteReader request{frame};
  const std::uint8_t version = request.u8();
  const std::uint8_t command = request.u8();
  const std::uint8_t request_status = request.u8();
  const std::uint8_t flags = request.u8();
  const std::uint16_t tag = request.u16();
  const std::size_t payload_length = request.u16();
  if (!request.ok() || version != kVersion) {
    return 0;
  }

  ByteWriter header{response.first(kHeaderLength)};
  ByteWriter payload{response.first(kMaxFrame).subspan(kHeaderLength)};
  const bool intact = request_status == std::to_underlying(Status::Ok) && flags == 0 &&
                      request.remaining() == payload_length;
  const Status status = intact ? run(Command{command}, request, payload) : Status::Malformed;
  if (status != Status::Ok) {
    payload.rewind(0);
  }

  header.u8(kVersion);
  header.u8(command);
  header.u8(std::to_underlying(status));
  header.u8(0);
  header.u16(tag);
  header.u16(static_cast<std::uint16_t>(payload.size()));
  return kHeaderLength + payload.size();
}

auto NativeProtocol::run(Command command, ByteReader& request, ByteWriter& response) -> Status {
  switch (command) {
    case Command::Info:
      return complete(request) ? info(response) : Status::Malformed;
    case Command::SetClock:
      return set_clock(request, response);
    case Command::Connect:
      return connect(request);
    case Command::Disconnect:
      if (!complete(request)) {
        return Status::Malformed;
      }
      session_.disconnect();
      return Status::Ok;
    case Command::Sequence:
      return sequence(request);
    case Command::Transfer:
      return transfer(request, response);
    case Command::SetReset:
      return set_reset(request);
    case Command::ReadVoltage:
      return complete(request) ? read_voltage(response) : Status::Malformed;
  }
  return Status::UnknownCommand;
}

auto NativeProtocol::info(ByteWriter& response) -> Status {
  constexpr std::uint32_t kHasSwd = 1U << 0;
  constexpr std::uint32_t kHasJtag = 1U << 1;
  constexpr std::uint32_t kHasTrace = 1U << 2;
  constexpr std::uint32_t kHasTargetPower = 1U << 3;
  constexpr std::uint32_t kHasVoltage = 1U << 4;
  response.u8(board::Identity::kVersionMajor);
  response.u8(board::Identity::kVersionMinor);
  response.u8(board::Identity::kVersionPatch);
  response.u8(0);
  response.u32(kHasSwd | kHasJtag | kHasTrace | kHasTargetPower | kHasVoltage);
  response.u16(kMaxFrame);
  return Status::Ok;
}

auto NativeProtocol::set_clock(ByteReader& request, ByteWriter& response) -> Status {
  const std::uint32_t hz = request.u32();
  if (!complete(request)) {
    return Status::Malformed;
  }
  response.u32(session_.set_clock(hz));
  return Status::Ok;
}

auto NativeProtocol::connect(ByteReader& request) -> Status {
  constexpr std::uint8_t kSwd = 1;
  constexpr std::uint8_t kJtag = 2;
  const std::uint8_t wire = request.u8();
  if (!complete(request) || (wire != kSwd && wire != kJtag)) {
    return Status::Malformed;
  }
  session_.connect(wire == kJtag ? Wire::Jtag : Wire::Swd);
  return Status::Ok;
}

auto NativeProtocol::sequence(ByteReader& request) -> Status {
  const std::size_t count = request.u16();
  const auto bits = request.bytes(Swd::bytes_for(count));
  if (!complete(request) || count == 0) {
    return Status::Malformed;
  }
  return session_.send(bits, count) ? Status::Ok : Status::NotConnected;
}

auto NativeProtocol::transfer(ByteReader& request, ByteWriter& response) -> Status {
  const std::uint16_t count = request.u16();

  // Look ahead: every operation has to be there and make sense, and every value read has to fit in
  // the answer, before anything reaches the target.
  constexpr std::size_t kFixedAnswer = 5;
  ByteReader ahead{request};
  std::size_t reads = 0;
  bool valid = true;
  for (unsigned index = 0; index < count && ahead.ok(); ++index) {
    const std::uint8_t bits = ahead.u8();
    const Request access{bits};
    // The other bits, which CMSIS-DAP has a use for, have none here.
    valid = valid && bits == access.wire_bits();
    if (access.read()) {
      ++reads;
    } else {
      ahead.u32();
    }
  }
  if (!valid || !complete(ahead) || response.space() < kFixedAnswer + (4 * reads)) {
    return Status::Malformed;
  }
  if (session_.wire() == Wire::None || !session_.select(0)) {
    return Status::NotConnected;
  }

  ByteWriter fixed{response.reserve(kFixedAnswer)};
  const std::size_t values_start = response.size();
  Batch batch{session_, response};
  for (unsigned index = 0; index < count; ++index) {
    const Request access{request.u8()};
    if (!batch.run({.request = access, .data = access.read() ? 0 : request.u32()})) {
      break;
    }
  }
  const Batch::Result result = batch.finish();
  fixed.u16(result.completed);
  fixed.u8(std::to_underlying(result.ack));
  fixed.u16(static_cast<std::uint16_t>((response.size() - values_start) / 4));
  return Status::Ok;
}

auto NativeProtocol::read_voltage(ByteWriter& response) const -> Status {
  const auto millivolts = supply_.millivolts();
  if (!millivolts) {
    return Status::Internal;
  }
  response.u16(*millivolts);
  return Status::Ok;
}

auto NativeProtocol::set_reset(ByteReader& request) -> Status {
  const std::uint8_t asserted = request.u8();
  if (!complete(request) || asserted > 1) {
    return Status::Malformed;
  }
  return session_.set_reset(asserted == 1) ? Status::Ok : Status::NotConnected;
}

}  // namespace dseg::debug
