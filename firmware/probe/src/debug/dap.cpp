#include "debug/dap.hpp"

#include <algorithm>
#include <chrono>
#include <utility>

#include "board/board.hpp"
#include "board/identity.hpp"
#include "board/pins.hpp"
#include "chip/time.hpp"
#include "chip/unique_id.hpp"
#include "chip/watchdog.hpp"

namespace dseg::debug {
namespace {

using board::Identity;
using chip::Watchdog;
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

/// The pins of `DAP_SWJ_Pins`, a bit for each: their levels, or a choice of them.
class PinSet {
 public:
  explicit constexpr PinSet(std::uint8_t bits) : bits_{bits} {}

  static constexpr std::uint8_t kClock = 1U << 0;
  static constexpr std::uint8_t kData = 1U << 1;
  static constexpr std::uint8_t kJtagDataOut = 1U << 2;
  static constexpr std::uint8_t kJtagDataIn = 1U << 3;
  static constexpr std::uint8_t kJtagReset = 1U << 5;
  static constexpr std::uint8_t kReset = 1U << 7;

  [[nodiscard]] constexpr bool has(std::uint8_t pin) const { return (bits_ & pin) != 0; }
  [[nodiscard]] constexpr std::uint8_t bits() const { return bits_; }

  /// Whether the pins in `chosen` have the same levels in both.
  [[nodiscard]] constexpr bool matches(PinSet other, PinSet chosen) const {
    return ((bits_ ^ other.bits_) & chosen.bits_) == 0;
  }

  /// The levels on the probe's side of the translators, and nRESET's as the ADC sees it: it
  /// follows the line within a few milliseconds.
  [[nodiscard]] static PinSet read(const board::TargetSupply& supply) {
    unsigned bits = 0;
    bits |= board::kSwdClock.is_high() ? kClock : 0U;
    bits |= board::kSwdDataIn.is_high() ? kData : 0U;
    bits |= board::kJtagDataOut.is_high() ? kJtagDataOut : 0U;
    bits |= board::kJtagDataIn.is_high() ? kJtagDataIn : 0U;
    bits |= board::kJtagReset.is_high() ? kJtagReset : 0U;
    bits |= supply.reset_is_high() ? kReset : 0U;
    return PinSet{static_cast<std::uint8_t>(bits)};
  }

 private:
  std::uint8_t bits_;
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
  const bool known = dispatch(Command{id}, request, response);
  if (!known || !request.ok()) {
    // The standard's answer to a command the probe does not have, given to a truncated one, too.
    // Where the next command would start is unknown, so the rest of the packet goes unread.
    response.rewind(start);
    put(response, Status::Error);
    request.bytes(request.remaining());
  }
}

bool Dap::dispatch(Command command, ByteReader& request, ByteWriter& response) {
  switch (command) {
    case Command::Info:
      info(request, response);
      return true;
    case Command::HostStatus:
      host_status(request, response);
      return true;
    case Command::Connect:
      connect(request, response);
      return true;
    case Command::Disconnect:
      disconnect(response);
      return true;
    case Command::TransferConfigure:
      configure_transfers(request, response);
      return true;
    case Command::Transfer:
      transfer(request, response);
      return true;
    case Command::TransferBlock:
      transfer_block(request, response);
      return true;
    case Command::TransferAbort:
      // Transfers are over before the next packet is read, so there is never one to abort. The
      // command has no answer.
      response.rewind(response.size() - 1);
      return true;
    case Command::WriteAbort:
      write_abort(request, response);
      return true;
    case Command::Delay:
      delay(request, response);
      return true;
    case Command::ResetTarget:
      reset_target(response);
      return true;
    case Command::Pins:
      pins(request, response);
      return true;
    case Command::Clock:
      set_clock(request, response);
      return true;
    case Command::Sequence:
      sequence(request, response);
      return true;
    case Command::SwdConfigure:
      configure_swd(request, response);
      return true;
    case Command::SwdSequence:
      swd_sequence(request, response);
      return true;
    case Command::JtagSequence:
      jtag_sequence(request, response);
      return true;
    case Command::JtagConfigure:
      configure_jtag(request, response);
      return true;
    case Command::JtagIdcode:
      jtag_idcode(request, response);
      return true;
    case Command::QueueCommands:
    case Command::ExecuteCommands:
      if (executing_) {
        return false;
      }
      execute_commands(request, response);
      return true;
    case Command::EnterBootloader:
      session_.disconnect();
      enter_bootloader_ = true;
      put(response, Status::Ok);
      return true;
    case Command::SwdSampling:
      set_sampling(request, response);
      return true;
    case Command::StartReport:
      start_report(response);
      return true;
  }
  const std::uint8_t id = std::to_underlying(command);
  return trace_commands_.run(id, request, response) || supply_commands_.run(id, request, response);
}

void Dap::put(ByteWriter& response, Status status) { response.u8(std::to_underlying(status)); }

void Dap::info(ByteReader& request, ByteWriter& response) const {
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
    std::ranges::copy(text, response.reserve(text.size()).begin());
    response.u8(0);
  };

  switch (Item{request.u8()}) {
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
}

void Dap::host_status(ByteReader& request, ByteWriter& response) {
  constexpr std::uint8_t kConnected = 0;
  const std::uint8_t type = request.u8();
  const std::uint8_t on = request.u8();
  if (!request.ok()) {
    return;
  }
  if (type == kConnected) {
    if (on != 0) {
      board::StatusLed::turn_on();
    } else {
      board::StatusLed::turn_off();
    }
  }
  put(response, Status::Ok);
}

void Dap::connect(ByteReader& request, ByteWriter& response) {
  constexpr std::uint8_t kDefault = 0;
  constexpr std::uint8_t kSwd = 1;
  constexpr std::uint8_t kJtag = 2;
  constexpr std::uint8_t kFailed = 0;
  const std::uint8_t port = request.u8();
  if (!request.ok()) {
    return;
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
}

void Dap::disconnect(ByteWriter& response) {
  session_.disconnect();
  put(response, Status::Ok);
}

void Dap::configure_transfers(ByteReader& request, ByteWriter& response) {
  const std::uint8_t idle_cycles = request.u8();
  const std::uint16_t wait = request.u16();
  const std::uint16_t match = request.u16();
  if (!request.ok()) {
    return;
  }
  session_.set_idle_cycles(idle_cycles);
  RetryOptions retries = session_.retries();
  retries.wait = wait;
  retries.match = match;
  session_.set_retries(retries);
  put(response, Status::Ok);
}

void Dap::transfer(ByteReader& request, ByteWriter& response) {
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
  const auto status = response.reserve(2);
  if (!ahead.ok() || response.space() < 4 * reads || !session_.select(device)) {
    request = ahead;
    status[0] = 0;
    status[1] = std::to_underlying(Status::Error);
    return;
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
  status[0] = static_cast<std::uint8_t>(result.completed);
  status[1] = std::to_underlying(result.ack);
}

void Dap::transfer_block(ByteReader& request, ByteWriter& response) {
  const std::uint8_t device = request.u8();
  const std::uint16_t count = request.u16();
  // Blocks are plain reads or writes: the bits that ask for matching do not apply.
  const Request access{Request{request.u8()}.wire_bits()};
  const std::size_t length = std::size_t{4} * count;
  ByteReader values{access.read() ? std::span<const std::uint8_t>{} : request.bytes(length)};

  ByteWriter status{response.reserve(3)};
  if (!request.ok()) {
    return;
  }
  if ((access.read() && response.space() < length) || !session_.select(device)) {
    status.u16(0);
    put(status, Status::Error);
    return;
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
}

void Dap::write_abort(ByteReader& request, ByteWriter& response) {
  const std::uint8_t device = request.u8();
  const std::uint32_t value = request.u32();
  if (!request.ok()) {
    return;
  }
  const bool done =
      session_.select(device) && session_.access(Request::write_abort(), value).ack == Ack::Ok;
  put(response, done ? Status::Ok : Status::Error);
}

void Dap::delay(ByteReader& request, ByteWriter& response) {
  const microseconds time{request.u16()};
  if (!request.ok()) {
    return;
  }
  Watchdog::wait(time);
  put(response, Status::Ok);
}

void Dap::reset_target(ByteWriter& response) {
  session_.set_reset(true);
  Watchdog::wait(milliseconds{20});
  session_.set_reset(false);
  Watchdog::wait(milliseconds{10});
  put(response, Status::Ok);
  response.u8(0);  // No sequence of its own for any device.
}

void Dap::pins(ByteReader& request, ByteWriter& response) {
  constexpr microseconds kLongestWait = std::chrono::seconds{3};
  const PinSet levels{request.u8()};
  const PinSet chosen{request.u8()};
  const microseconds wait{request.u32()};
  if (!request.ok()) {
    return;
  }
  if (chosen.has(PinSet::kReset)) {
    session_.set_reset(!levels.has(PinSet::kReset));
  }
  std::uint8_t set = PinSet::kReset;
  if (const Wire wire = session_.wire(); wire != Wire::None) {
    const bool jtag = wire == Wire::Jtag;
    set |= PinSet::kClock | PinSet::kData | PinSet::kJtagReset;
    if (chosen.has(PinSet::kClock)) {
      (jtag ? board::kJtagClock : board::kSwdClock).set(levels.has(PinSet::kClock));
    }
    if (chosen.has(PinSet::kData)) {
      board::kSwdDataOut.set(levels.has(PinSet::kData));
    }
    if (jtag) {
      set |= PinSet::kJtagDataOut;
      if (chosen.has(PinSet::kJtagDataOut)) {
        board::kJtagDataOut.set(levels.has(PinSet::kJtagDataOut));
      }
    }
    if (chosen.has(PinSet::kJtagReset)) {
      board::kJtagReset.set(levels.has(PinSet::kJtagReset));
    }
  }

  // The host gives the pins some time to get where it has set them, and no more than they need. The
  // slowest is nRESET, behind its filter.
  constexpr milliseconds kStep{1};
  const PinSet awaited{static_cast<std::uint8_t>(chosen.bits() & set)};
  const chip::Deadline patience{std::min(wait, kLongestWait)};
  PinSet now = PinSet::read(supply_);
  while (!now.matches(levels, awaited) && !patience.expired()) {
    Watchdog::wait(kStep);
    now = PinSet::read(supply_);
  }
  response.u8(now.bits());
}

void Dap::set_clock(ByteReader& request, ByteWriter& response) {
  const std::uint32_t hz = request.u32();
  if (!request.ok()) {
    return;
  }
  session_.set_clock(hz);
  put(response, Status::Ok);
}

void Dap::sequence(ByteReader& request, ByteWriter& response) {
  constexpr std::size_t kZeroMeans = 256;
  const std::uint8_t count = request.u8();
  const std::size_t bits = count == 0 ? kZeroMeans : count;
  const auto data = request.bytes(Swd::bytes_for(bits));
  if (!request.ok()) {
    return;
  }
  put(response, session_.send(data, bits) ? Status::Ok : Status::Error);
}

void Dap::configure_swd(ByteReader& request, ByteWriter& response) {
  const std::uint8_t field = request.u8();
  if (!request.ok()) {
    return;
  }
  SwdOptions options = session_.swd_options();
  options.turnaround = static_cast<std::uint8_t>((field & 0x03) + 1);
  options.always_data_phase = (field & 0x04) != 0;
  session_.set_swd_options(options);
  put(response, Status::Ok);
}

void Dap::swd_sequence(ByteReader& request, ByteWriter& response) {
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
  if (!ahead.ok() || session_.wire() != Wire::Swd || response.space() < 1 + captured) {
    request = ahead;
    put(response, Status::Error);
    return;
  }

  put(response, Status::Ok);
  for (unsigned index = 0; index < count; ++index) {
    const SequenceEntry entry{request.u8()};
    const bool done = entry.captures()
                          ? session_.receive(response.reserve(entry.bytes()), entry.bits())
                          : session_.send(request.bytes(entry.bytes()), entry.bits());
    if (!done) {
      return;
    }
  }
}

void Dap::configure_jtag(ByteReader& request, ByteWriter& response) {
  const std::uint8_t count = request.u8();
  const auto instruction_lengths = request.bytes(count);
  if (!request.ok()) {
    return;
  }
  put(response, session_.set_jtag_chain(instruction_lengths) ? Status::Ok : Status::Error);
}

void Dap::jtag_sequence(ByteReader& request, ByteWriter& response) {
  const std::uint8_t count = request.u8();

  // Look ahead, so that a bad request is refused whole instead of being half sent.
  ByteReader ahead{request};
  std::size_t captured = 0;
  for (unsigned index = 0; index < count; ++index) {
    const SequenceEntry entry{ahead.u8()};
    ahead.bytes(entry.bytes());
    captured += entry.captures() ? entry.bytes() : 0;
  }
  if (!ahead.ok() || session_.wire() != Wire::Jtag || response.space() < 1 + captured) {
    request = ahead;
    put(response, Status::Error);
    return;
  }

  const std::size_t start = response.size();
  put(response, Status::Ok);
  for (unsigned index = 0; index < count; ++index) {
    const SequenceEntry entry{request.u8()};
    const auto sent = request.bytes(entry.bytes());
    const auto received = response.reserve(entry.captures() ? entry.bytes() : 0);
    if (!session_.exchange(entry.mode_select(), sent, received, entry.bits())) {
      request = ahead;
      response.rewind(start);
      put(response, Status::Error);
      return;
    }
  }
}

void Dap::jtag_idcode(ByteReader& request, ByteWriter& response) {
  const std::uint8_t device = request.u8();
  if (!request.ok()) {
    return;
  }
  const auto idcode = session_.select(device) ? session_.read_idcode() : std::nullopt;
  put(response, idcode ? Status::Ok : Status::Error);
  if (idcode) {
    response.u32(*idcode);
  }
}

void Dap::execute_commands(ByteReader& request, ByteWriter& response) {
  // Queued commands run at once, as if they had come with `DAP_ExecuteCommands`: the answer is
  // the same, only sooner.
  response.rewind(response.size() - 1);
  response.u8(std::to_underlying(Command::ExecuteCommands));

  const std::uint8_t count = request.u8();
  const auto ran = response.reserve(1);
  if (!request.ok()) {
    return;
  }
  ran[0] = 0;
  // Fewer commands run than were asked for if the request or the room for answers runs out.
  executing_ = true;
  while (ran[0] < count && request.remaining() > 0 && response.space() >= kLongestFixedAnswer) {
    run(request, response);
    ++ran[0];
  }
  executing_ = false;
}

void Dap::set_sampling(ByteReader& request, ByteWriter& response) {
  const std::uint8_t late = request.u8();
  if (!request.ok()) {
    return;
  }
  put(response, session_.set_late_sampling(late != 0) ? Status::Ok : Status::Error);
}

void Dap::start_report(ByteWriter& response) const {
  put(response, Status::Ok);
  response.u8(std::to_underlying(start_report_.cause));
  response.u8(std::to_underlying(start_report_.fault.kind));
  response.u32(start_report_.fault.address);
  response.u32(start_report_.fault.detail);
}

}  // namespace dseg::debug
