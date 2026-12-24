#include "debug/dap.hpp"

#include <algorithm>
#include <chrono>
#include <utility>

#include "board/board.hpp"
#include "board/identity.hpp"
#include "board/pins.hpp"
#include "chip/time.hpp"
#include "chip/unique_id.hpp"

namespace dseg::debug {
namespace {

using board::Identity;
using chip::CycleClock;
using core::ByteReader;
using core::ByteWriter;
using std::chrono::microseconds;
using std::chrono::milliseconds;

/// The longest answer whose length does not depend on the request: the serial number, with its
/// command, length and terminator. `DAP_ExecuteCommands` stops when less than this is left.
constexpr std::size_t kLongestFixedAnswer = 1 + 1 + chip::UniqueId::kDigits + 1;

/// The first byte of an entry of `DAP_SWD_Sequence` or `DAP_JTAG_Sequence`: a number of clocks,
/// and what happens during them.
class SequenceEntry {
 public:
  explicit constexpr SequenceEntry(std::uint8_t info) : info_{info} {}

  [[nodiscard]] constexpr std::size_t bits() const {
    const std::size_t count = info_ & 0x3F;
    return count == 0 ? 64 : count;
  }
  [[nodiscard]] constexpr std::size_t bytes() const { return Swd::bytes_for(bits()); }
  /// The level of TMS. In SWD this bit means nothing.
  [[nodiscard]] constexpr bool mode_select() const { return (info_ & 0x40) != 0; }
  /// The host wants to know what the target sends.
  [[nodiscard]] constexpr bool captures() const { return (info_ & 0x80) != 0; }

 private:
  std::uint8_t info_;
};

}  // namespace

Dap::Reply Dap::handle(std::span<const std::uint8_t> request, std::span<std::uint8_t> response) {
  packet_size_ = response.size();
  enter_bootloader_ = false;
  ByteReader reader{request};
  ByteWriter writer{response};
  if (reader.remaining() > 0) {
    run(reader, writer);
  }
  return {.length = writer.size(), .enter_bootloader = enter_bootloader_};
}

void Dap::run(ByteReader& request, ByteWriter& response) {
  const std::size_t start = response.size();
  const std::uint8_t id = request.u8();
  response.u8(id);
  switch (dispatch(id, request, response)) {
    case DapOutcome::Answered:
      break;
    case DapOutcome::Ok:
      response.u8(std::to_underlying(DapStatus::Ok));
      break;
    case DapOutcome::Error:
      response.u8(std::to_underlying(DapStatus::Error));
      break;
    case DapOutcome::Unknown:
    case DapOutcome::Truncated:
      // The standard's answer to a command the probe does not have, given to a truncated one, too.
      // Where the next command would start is unknown, so the rest of the packet goes unread.
      response.rewind(start);
      response.u8(std::to_underlying(DapStatus::Error));
      request.bytes(request.remaining());
      break;
  }
}

DapOutcome Dap::dispatch(std::uint8_t id, ByteReader& request, ByteWriter& response) {
  switch (Command{id}) {
    case Command::Info:
      return info(request, response);
    case Command::HostStatus:
      return host_status(request);
    case Command::Connect:
      return connect(request, response);
    case Command::Disconnect:
      return disconnect();
    case Command::TransferConfigure:
      return configure_transfers(request);
    case Command::Transfer:
      return transfer(request, response);
    case Command::TransferBlock:
      return transfer_block(request, response);
    case Command::TransferAbort:
      // The next packet is only read when the transfers in this one are over, so there is never
      // one to abort. They don't take long, either: the first that a target leaves unanswered for
      // `Session::kLongestRetry` is the last. The command has no answer.
      response.rewind(response.size() - 1);
      return DapOutcome::Answered;
    case Command::WriteAbort:
      return write_abort(request);
    case Command::Delay:
      return delay(request);
    case Command::ResetTarget:
      return reset_target(response);
    case Command::Pins:
      return pins(request, response);
    case Command::Clock:
      return set_clock(request);
    case Command::Sequence:
      return sequence(request);
    case Command::SwdConfigure:
      return configure_swd(request);
    case Command::SwdSequence:
      return swd_sequence(request, response);
    case Command::JtagSequence:
      return jtag_sequence(request, response);
    case Command::JtagConfigure:
      return configure_jtag(request);
    case Command::JtagIdcode:
      return jtag_idcode(request, response);
    case Command::QueueCommands:
    case Command::ExecuteCommands:
      return executing_ ? DapOutcome::Unknown : execute_commands(request, response);
    case Command::EnterBootloader:
      return enter_bootloader();
    case Command::SwdSampling:
      return set_sampling(request);
    case Command::StartReport:
      return start_report(response);
  }
  const DapOutcome outcome = trace_commands_.run(id, request, response);
  return outcome == DapOutcome::Unknown ? supply_commands_.run(id, request, response) : outcome;
}

DapOutcome Dap::info(ByteReader& request, ByteWriter& response) const {
  enum class Item : std::uint8_t {
    Vendor = 0x01,
    Product = 0x02,
    SerialNumber = 0x03,
    ProtocolVersion = 0x04,
    FirmwareVersion = 0x09,
    Capabilities = 0xF0,
    TraceBufferSize = 0xFD,
    PacketCount = 0xFE,
    PacketSize = 0xFF,
  };
  constexpr std::uint8_t kHasSwd = 1U << 0;
  constexpr std::uint8_t kHasJtag = 1U << 1;
  constexpr std::uint8_t kHasTraceByUart = 1U << 2;
  constexpr std::uint8_t kHasAtomicCommands = 1U << 4;
  constexpr std::uint8_t kHasTraceEndpoint = 1U << 6;

  const auto put_text = [&response](std::string_view text) {
    response.u8(static_cast<std::uint8_t>(text.size() + 1));
    response.text(text);
    response.u8(0);
  };

  const Item item{request.u8()};
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  switch (item) {
    case Item::Vendor:
      put_text(Identity::kManufacturer);
      break;
    case Item::Product:
      put_text(Identity::kProduct);
      break;
    case Item::SerialNumber:
      put_text(serial_number_);
      break;
    case Item::ProtocolVersion:
      put_text("2.1.1");
      break;
    case Item::FirmwareVersion:
      put_text(Identity::kVersion);
      break;
    case Item::Capabilities:
      response.u8(1);
      response.u8(kHasSwd | kHasJtag | kHasTraceByUart | kHasAtomicCommands | kHasTraceEndpoint);
      break;
    case Item::TraceBufferSize:
      response.u8(4);
      response.u32(Trace::kBufferSize);
      break;
    case Item::PacketCount:
      response.u8(1);
      response.u8(kPacketCount);
      break;
    case Item::PacketSize:
      response.u8(2);
      response.u16(static_cast<std::uint16_t>(packet_size_));
      break;
    default:
      response.u8(0);
      break;
  }
  return DapOutcome::Answered;
}

DapOutcome Dap::host_status(ByteReader& request) {
  constexpr std::uint8_t kConnected = 0;
  const std::uint8_t type = request.u8();
  const std::uint8_t on = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  if (type == kConnected) {
    status_led_.set(on != 0);
  }
  return DapOutcome::Ok;
}

DapOutcome Dap::connect(ByteReader& request, ByteWriter& response) {
  constexpr std::uint8_t kDefault = 0;
  constexpr std::uint8_t kSwd = 1;
  constexpr std::uint8_t kJtag = 2;
  constexpr std::uint8_t kFailed = 0;
  const std::uint8_t port = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  switch (port) {
    case kDefault:
    case kSwd:
      session_.connect(Wire::Swd);
      response.u8(kSwd);
      break;
    case kJtag:
      session_.connect(Wire::Jtag);
      response.u8(kJtag);
      break;
    default:
      session_.disconnect();
      response.u8(kFailed);
      break;
  }
  return DapOutcome::Answered;
}

DapOutcome Dap::disconnect() {
  session_.disconnect();
  return DapOutcome::Ok;
}

DapOutcome Dap::configure_transfers(ByteReader& request) {
  const std::uint8_t idle_cycles = request.u8();
  const std::uint16_t wait = request.u16();
  const std::uint16_t match = request.u16();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  session_.set_idle_cycles(idle_cycles);
  RetryOptions retries = session_.retries();
  retries.wait = wait;
  retries.match = match;
  session_.set_retries(retries);
  return DapOutcome::Ok;
}

DapOutcome Dap::transfer(ByteReader& request, ByteWriter& response) {
  const std::uint8_t device = request.u8();
  const std::uint8_t count = request.u8();

  // Look ahead: the whole request has to be there, and every value read has to fit in the
  // answer, before anything reaches the target.
  ByteReader ahead{request};
  std::size_t reads = 0;
  for (unsigned index = 0; index < count; ++index) {
    if (Request{ahead.u8()}.has_data()) {
      ahead.u32();
    } else {
      ++reads;
    }
  }
  if (!ahead.ok()) {
    return DapOutcome::Truncated;
  }
  ByteWriter status{response.reserve(2)};
  if (response.space() < 4 * reads || !session_.select(device)) {
    request = ahead;
    status.u8(0);
    status.u8(std::to_underlying(DapStatus::Error));
    return DapOutcome::Answered;
  }

  Batch batch{session_, response};
  for (unsigned index = 0; index < count; ++index) {
    Operation operation{.request = Request{request.u8()}};
    if (operation.request.has_data()) {
      operation.data = request.u32();
    }
    if (!batch.run(operation)) {
      break;
    }
  }
  const Batch::Result result = batch.finish();
  request = ahead;
  status.u8(static_cast<std::uint8_t>(result.completed));
  status.u8(std::to_underlying(result.ack));
  return DapOutcome::Answered;
}

DapOutcome Dap::transfer_block(ByteReader& request, ByteWriter& response) {
  const std::uint8_t device = request.u8();
  const std::uint16_t count = request.u16();
  // Blocks are plain reads or writes: the bits that ask for matching do not apply.
  const Request access{Request{request.u8()}.wire_bits()};
  const std::size_t length = std::size_t{4} * count;
  ByteReader values{access.read() ? std::span<const std::uint8_t>{} : request.bytes(length)};
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }

  ByteWriter status{response.reserve(3)};
  if ((access.read() && response.space() < length) || !session_.select(device)) {
    status.u16(0);
    status.u8(std::to_underlying(DapStatus::Error));
    return DapOutcome::Answered;
  }

  Batch batch{session_, response};
  for (unsigned index = 0; index < count; ++index) {
    if (!batch.run({.request = access, .data = access.read() ? 0 : values.u32()})) {
      break;
    }
  }
  const Batch::Result result = batch.finish();
  status.u16(result.completed);
  status.u8(std::to_underlying(result.ack));
  return DapOutcome::Answered;
}

DapOutcome Dap::write_abort(ByteReader& request) {
  const std::uint8_t device = request.u8();
  const std::uint32_t value = request.u32();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  const bool done =
      session_.select(device) && session_.access(Request::write_abort(), value).ack == Ack::Ok;
  return done ? DapOutcome::Ok : DapOutcome::Error;
}

DapOutcome Dap::delay(ByteReader& request) {
  const microseconds time{request.u16()};
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  CycleClock::wait(time);
  return DapOutcome::Ok;
}

DapOutcome Dap::reset_target(ByteWriter& response) {
  const bool ours = session_.set_reset(true);
  if (ours) {
    CycleClock::wait(milliseconds{20});
    static_cast<void>(session_.set_reset(false));
    CycleClock::wait(milliseconds{10});
  }
  response.u8(std::to_underlying(ours ? DapStatus::Ok : DapStatus::Error));
  response.u8(0);  // No sequence of its own for any device.
  return DapOutcome::Answered;
}

DapOutcome Dap::pins(ByteReader& request, ByteWriter& response) {
  constexpr chip::Deadline::Limit kLongestWait{std::chrono::seconds{3}};
  const PinSet levels{request.u8()};
  const PinSet chosen{request.u8()};
  const microseconds wait{request.u32()};
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  const PinSet awaited = session_.set_pins(levels, chosen);

  // The host gives the pins some time to get where it has set them, and no more than they need. The
  // slowest is nRESET, behind its filter.
  constexpr milliseconds kStep{1};
  const chip::Deadline patience{kLongestWait.or_less(wait)};
  PinSet now = read_pins();
  while (!now.matches(levels, awaited) && !patience.expired()) {
    CycleClock::wait(kStep);
    now = read_pins();
  }
  response.u8(now.bits());
  return DapOutcome::Answered;
}

PinSet Dap::read_pins() const {
  unsigned bits = 0;
  bits |= board::kSwdClock.is_high() ? PinSet::kClock : 0;
  bits |= board::kSwdDataIn.is_high() ? PinSet::kData : 0;
  bits |= board::kJtagDataOut.is_high() ? PinSet::kJtagDataOut : 0;
  bits |= board::kJtagDataIn.is_high() ? PinSet::kJtagDataIn : 0;
  bits |= board::kJtagReset.is_high() ? PinSet::kJtagReset : 0;
  bits |= supply_.reset_is_high() ? PinSet::kReset : 0;
  return PinSet{bits};
}

DapOutcome Dap::set_clock(ByteReader& request) {
  const std::uint32_t hz = request.u32();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  if (hz == 0) {
    return DapOutcome::Error;
  }
  session_.set_clock(hz);
  return DapOutcome::Ok;
}

DapOutcome Dap::sequence(ByteReader& request) {
  constexpr std::size_t kZeroMeans = 256;
  const std::uint8_t count = request.u8();
  const std::size_t bits = count == 0 ? kZeroMeans : count;
  const auto data = request.bytes(Swd::bytes_for(bits));
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  return session_.send(data, bits) ? DapOutcome::Ok : DapOutcome::Error;
}

DapOutcome Dap::configure_swd(ByteReader& request) {
  const std::uint8_t field = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  SwdOptions options = session_.swd_options();
  options.turnaround = static_cast<std::uint8_t>((field & 0x03) + 1);
  options.always_data_phase = (field & 0x04) != 0;
  session_.set_swd_options(options);
  return DapOutcome::Ok;
}

DapOutcome Dap::swd_sequence(ByteReader& request, ByteWriter& response) {
  const std::uint8_t count = request.u8();

  // Look ahead, so that a bad request is refused whole instead of being half sent.
  ByteReader ahead{request};
  std::size_t captured = 0;
  for (unsigned index = 0; index < count; ++index) {
    const SequenceEntry entry{ahead.u8()};
    if (entry.captures()) {
      captured += entry.bytes();
    } else {
      ahead.bytes(entry.bytes());
    }
  }
  if (!ahead.ok()) {
    return DapOutcome::Truncated;
  }
  if (session_.wire() != Wire::Swd || response.space() < 1 + captured) {
    request = ahead;
    return DapOutcome::Error;
  }

  response.u8(std::to_underlying(DapStatus::Ok));
  for (unsigned index = 0; index < count; ++index) {
    const SequenceEntry entry{request.u8()};
    bool done = false;
    if (entry.captures()) {
      // The target keeps the line while what comes next is from there, too.
      ByteReader next{request};
      const bool more = index + 1 < count && SequenceEntry{next.u8()}.captures();
      done = session_.receive(response.reserve(entry.bytes()), entry.bits(),
                              more ? Swd::NextDriver::Target : Swd::NextDriver::Probe);
    } else {
      done = session_.send(request.bytes(entry.bytes()), entry.bits());
    }
    if (!done) {
      break;
    }
  }
  return DapOutcome::Answered;
}

DapOutcome Dap::configure_jtag(ByteReader& request) {
  const std::uint8_t count = request.u8();
  const auto instruction_lengths = request.bytes(count);
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  return session_.set_jtag_chain(instruction_lengths) ? DapOutcome::Ok : DapOutcome::Error;
}

DapOutcome Dap::jtag_sequence(ByteReader& request, ByteWriter& response) {
  const std::uint8_t count = request.u8();

  // Look ahead, so that a bad request is refused whole instead of being half sent.
  ByteReader ahead{request};
  std::size_t captured = 0;
  for (unsigned index = 0; index < count; ++index) {
    const SequenceEntry entry{ahead.u8()};
    ahead.bytes(entry.bytes());
    captured += entry.captures() ? entry.bytes() : 0;
  }
  if (!ahead.ok()) {
    return DapOutcome::Truncated;
  }
  if (session_.wire() != Wire::Jtag || response.space() < 1 + captured) {
    request = ahead;
    return DapOutcome::Error;
  }

  const std::size_t start = response.size();
  response.u8(std::to_underlying(DapStatus::Ok));
  for (unsigned index = 0; index < count; ++index) {
    const SequenceEntry entry{request.u8()};
    const auto sent = request.bytes(entry.bytes());
    const auto received = response.reserve(entry.captures() ? entry.bytes() : 0);
    if (!session_.exchange(entry.mode_select(), sent, received, entry.bits())) {
      request = ahead;
      response.rewind(start);
      return DapOutcome::Error;
    }
  }
  return DapOutcome::Answered;
}

DapOutcome Dap::jtag_idcode(ByteReader& request, ByteWriter& response) {
  const std::uint8_t device = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  const auto idcode = session_.select(device) ? session_.read_idcode() : std::nullopt;
  if (!idcode) {
    return DapOutcome::Error;
  }
  response.u8(std::to_underlying(DapStatus::Ok));
  response.u32(*idcode);
  return DapOutcome::Answered;
}

DapOutcome Dap::execute_commands(ByteReader& request, ByteWriter& response) {
  // Queued commands run at once, as if they had come with `DAP_ExecuteCommands`: the answer is
  // the same, only sooner.
  response.rewind(response.size() - 1);
  response.u8(std::to_underlying(Command::ExecuteCommands));

  const std::uint8_t count = request.u8();
  const auto ran = response.reserve(1);
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  ran[0] = 0;
  // Fewer commands run than were asked for if the request or the room for answers runs out.
  executing_ = true;
  while (ran[0] < count && request.remaining() > 0 && response.space() >= kLongestFixedAnswer) {
    run(request, response);
    ++ran[0];
  }
  executing_ = false;
  return DapOutcome::Answered;
}

DapOutcome Dap::enter_bootloader() {
  session_.disconnect();
  enter_bootloader_ = true;
  return DapOutcome::Ok;
}

DapOutcome Dap::set_sampling(ByteReader& request) {
  const std::uint8_t late = request.u8();
  if (!request.ok()) {
    return DapOutcome::Truncated;
  }
  return session_.set_late_sampling(late != 0) ? DapOutcome::Ok : DapOutcome::Error;
}

DapOutcome Dap::start_report(ByteWriter& response) const {
  response.u8(std::to_underlying(DapStatus::Ok));
  response.u8(std::to_underlying(start_report_.cause));
  response.u8(std::to_underlying(start_report_.fault.kind));
  response.u32(start_report_.fault.address);
  response.u32(start_report_.fault.detail);
  return DapOutcome::Answered;
}

}  // namespace dseg::debug
