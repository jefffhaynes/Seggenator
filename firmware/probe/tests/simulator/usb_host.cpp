#include "simulator/usb_host.hpp"

#include <algorithm>
#include <format>
#include <iterator>
#include <utility>

#include "core/byte_io.hpp"
#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

using core::ByteReader;
using core::ByteWriter;
using usb::Endpoint;
using usb::Interface;
using Reply = UsbController::Reply;

constexpr std::uint8_t kReadDevice = 0x80;
constexpr std::uint8_t kWriteDevice = 0x00;
constexpr std::uint8_t kWriteInterface = 0x01;
constexpr std::uint8_t kWriteEndpoint = 0x02;
constexpr std::uint8_t kWriteClass = 0x21;

constexpr std::uint8_t kClearFeature = 1;
constexpr std::uint8_t kSetFeature = 3;
constexpr std::uint8_t kSetAddress = 5;
constexpr std::uint8_t kGetDescriptor = 6;
constexpr std::uint8_t kSetConfiguration = 9;
constexpr std::uint8_t kSetInterface = 11;
constexpr std::uint8_t kSetLineCoding = 0x20;

constexpr std::uint16_t kDevice = 0x0100;
constexpr std::uint16_t kConfiguration = 0x0200;
constexpr std::uint8_t kInterfaceType = 4;
constexpr std::uint8_t kEndpointType = 5;

/// The feature that halts an endpoint.
constexpr std::uint16_t kHalt = 0;

/// How long the host resets the bus, in seconds.
constexpr double kReset = 10e-3;

}  // namespace

UsbHost::UsbHost(ProbeModel& probe, usb::Speed speed)
    : probe_{probe}, speed_{speed}, controller_{probe.clocks()} {
  probe_.connect_usb(this);
}

UsbHost::~UsbHost() { probe_.connect_usb(nullptr); }

void UsbHost::send(Endpoint endpoint, std::span<const std::uint8_t> data) {
  const auto found = pipes_.find(endpoint);
  if (found == pipes_.end()) {
    throw Failure{
        std::format("the host has not opened endpoint {:#04x}", std::to_underlying(endpoint))};
  }
  Pipe& pipe = found->second;
  do {
    const auto packet = data.first(std::min(data.size(), pipe.packet_size));
    pipe.packets.emplace_back(packet.begin(), packet.end());
    data = data.subspan(packet.size());
  } while (!data.empty());
  wake();
}

std::size_t UsbHost::unsent(Endpoint endpoint) const {
  const auto pipe = pipes_.find(endpoint);
  return pipe == pipes_.end() ? 0 : pipe->second.packets.size();
}

std::optional<UsbHost::Bytes> UsbHost::receive(Endpoint endpoint, std::size_t most) {
  const auto pipe = pipes_.find(endpoint);
  if (pipe == pipes_.end()) {
    return std::nullopt;
  }
  auto& packets = pipe->second.packets;
  std::size_t length = 0;
  const auto last = std::ranges::find_if(packets, [&](const Bytes& packet) {
    length += packet.size();
    return packet.size() < pipe->second.packet_size || length >= most;
  });
  if (last == packets.end()) {
    return std::nullopt;
  }
  if (length > most) {
    throw Failure{std::format("the probe sent {} bytes to a host that wanted {}", length, most)};
  }
  Bytes data;
  for (auto packet = packets.begin(); packet != std::next(last); ++packet) {
    data.insert(data.end(), packet->begin(), packet->end());
  }
  packets.erase(packets.begin(), std::next(last));
  return data;
}

void UsbHost::set_reading(Endpoint endpoint, bool reading) {
  if (reading) {
    not_reading_.erase(endpoint);
  } else {
    not_reading_.insert(endpoint);
  }
  wake();
}

void UsbHost::control(const Request& request, Bytes data, std::function<void(const Answer&)> done) {
  control_.push_back({.request = request, .data = std::move(data), .done = std::move(done)});
  wake();
}

void UsbHost::set_serial_rate(std::uint32_t hz) {
  Bytes coding(7);
  ByteWriter writer{coding};
  writer.u32(hz);
  // One stop bit, no parity, 8 data bits.
  writer.u8(0);
  writer.u8(0);
  writer.u8(8);
  control({.type = kWriteClass,
           .request = kSetLineCoding,
           .value = 0,
           .index = std::to_underlying(Interface::SerialControl),
           .length = static_cast<std::uint16_t>(coding.size())},
          coding);
}

void UsbHost::clear_halt(Endpoint endpoint) {
  restart_pipes({.type = kWriteEndpoint,
                 .request = kClearFeature,
                 .value = kHalt,
                 .index = std::to_underlying(endpoint),
                 .length = 0},
                [endpoint](Endpoint other, const Pipe&) { return other == endpoint; });
}

void UsbHost::select(Interface interface) {
  const std::uint8_t number = std::to_underlying(interface);
  restart_pipes(
      {.type = kWriteInterface, .request = kSetInterface, .value = 0, .index = number, .length = 0},
      [number](Endpoint, const Pipe& pipe) { return pipe.interface == number; });
}

void UsbHost::halt(Endpoint endpoint) {
  require({.type = kWriteEndpoint,
           .request = kSetFeature,
           .value = kHalt,
           .index = std::to_underlying(endpoint),
           .length = 0},
          {});
}

void UsbHost::unplug() {
  suspend();
  forget();
  bus_ = Bus::Unplugged;
}

void UsbHost::plug_in() {
  bus_ = Bus::Waiting;
  wake();
}

void UsbHost::suspend() {
  if (bus_ == Bus::Running) {
    packet_.reset();
    controller_.suspend();
    bus_ = Bus::Suspended;
  }
}

void UsbHost::resume() {
  if (bus_ == Bus::Suspended) {
    controller_.resume();
    bus_ = Bus::Running;
    wake();
  }
}

void UsbHost::reset() { plug_in(); }

bool UsbHost::due(std::uint64_t now) const {
  if (!controller_.connected()) {
    return bus_ != Bus::Waiting && bus_ != Bus::Unplugged;
  }
  if (!controller_.interrupt_on()) {
    return false;
  }
  switch (bus_) {
    case Bus::Waiting:
      return true;
    case Bus::Resetting:
      return now >= reset_ends_at_;
    case Bus::Running:
      return packet_ ? now >= packet_->ends_at : !idle_ || news();
    default:
      return false;
  }
}

void UsbHost::advance(std::uint64_t now) {
  if (idle_) {
    // What woke the host has just happened.
    idle_ = false;
    free_since_ = now;
  }
  while (due(now)) {
    if (!controller_.connected()) {
      forget();
      bus_ = Bus::Waiting;
    } else if (bus_ == Bus::Waiting) {
      begin_reset(now);
    } else if (bus_ == Bus::Resetting) {
      end_reset();
    } else if (packet_) {
      free_since_ = packet_->ends_at;
      end_packet(std::exchange(packet_, std::nullopt)->address);
    } else if (!start_packet()) {
      idle_ = true;
      woken_ = false;
      changes_seen_ = controller_.changes();
    }
  }
}

void UsbHost::forget() {
  configured_ = false;
  pipes_.clear();
  control_.clear();
  packet_.reset();
}

void UsbHost::begin_reset(std::uint64_t now) {
  forget();
  bus_ = Bus::Resetting;
  reset_ends_at_ = now + static_cast<std::uint64_t>(probe_.clocks().cycles(kReset));
  controller_.begin_reset();
}

void UsbHost::end_reset() {
  bus_ = Bus::Running;
  idle_ = false;
  free_since_ = reset_ends_at_;
  controller_.end_reset(speed_);
  enumerate();
}

void UsbHost::enumerate() {
  constexpr std::uint16_t kFirstRead = 64;
  constexpr std::uint16_t kDeviceLength = 18;
  constexpr std::uint16_t kHeaderLength = 9;
  constexpr std::uint16_t kAddress = 7;
  require({.type = kReadDevice,
           .request = kGetDescriptor,
           .value = kDevice,
           .index = 0,
           .length = kFirstRead},
          {});
  require(
      {.type = kWriteDevice, .request = kSetAddress, .value = kAddress, .index = 0, .length = 0},
      {});
  require({.type = kReadDevice,
           .request = kGetDescriptor,
           .value = kDevice,
           .index = 0,
           .length = kDeviceLength},
          {});
  require({.type = kReadDevice,
           .request = kGetDescriptor,
           .value = kConfiguration,
           .index = 0,
           .length = kHeaderLength},
          [this](const Answer& header) { read_configuration(header); });
}

void UsbHost::read_configuration(const Answer& header) {
  ByteReader reader{header.data};
  reader.u16();
  const std::uint16_t total = reader.u16();
  reader.u8();
  const std::uint8_t number = reader.u8();
  if (!reader.ok()) {
    throw Failure{"the probe's configuration descriptor is too short"};
  }
  require({.type = kReadDevice,
           .request = kGetDescriptor,
           .value = kConfiguration,
           .index = 0,
           .length = total},
          [this, number](const Answer& configuration) {
            require({.type = kWriteDevice,
                     .request = kSetConfiguration,
                     .value = number,
                     .index = 0,
                     .length = 0},
                    [this, configuration](const Answer& /*done*/) {
                      open_pipes(configuration.data);
                      configured_ = true;
                    });
          });
}

void UsbHost::open_pipes(std::span<const std::uint8_t> configuration) {
  std::uint8_t interface = 0;
  while (!configuration.empty()) {
    ByteReader descriptor{configuration};
    const std::uint8_t length = descriptor.u8();
    if (length < 2 || length > configuration.size()) {
      throw Failure{"the probe's configuration ends in the middle of a descriptor"};
    }
    const std::uint8_t type = descriptor.u8();
    if (type == kInterfaceType) {
      interface = descriptor.u8();
    } else if (type == kEndpointType) {
      const Endpoint endpoint{descriptor.u8()};
      descriptor.u8();
      Pipe& pipe = pipes_[endpoint];
      pipe.packet_size = descriptor.u16();
      pipe.interface = interface;
    }
    configuration = configuration.subspan(length);
  }
}

void UsbHost::restart_pipes(const Request& request,
                            const std::function<bool(Endpoint, const Pipe&)>& chosen) {
  for (auto& [endpoint, pipe] : pipes_) {
    if (chosen(endpoint, pipe)) {
      pipe.packets.clear();
      pipe.restarting = true;
    }
  }
  require(request, [this, chosen](const Answer& /*done*/) {
    for (auto& [endpoint, pipe] : pipes_) {
      if (chosen(endpoint, pipe)) {
        pipe.second = false;
        pipe.restarting = false;
      }
    }
  });
}

void UsbHost::require(const Request& request, std::function<void(const Answer&)> done) {
  control(request, {}, [request, done = std::move(done)](const Answer& answer) {
    if (!answer.accepted) {
      throw Failure{std::format("the probe refused request {} with value {:#06x}", request.request,
                                request.value)};
    }
    if (done) {
      done(answer);
    }
  });
}

bool UsbHost::start_packet() {
  const auto put = [this](std::uint8_t address, std::size_t length) {
    packet_ = {.address = address, .ends_at = free_since_ + duration(length)};
    last_address_ = address;
    return true;
  };
  const auto try_pipe = [&](const auto& entry) {
    const auto length = next_packet(entry.first, entry.second);
    return length && put(std::to_underlying(entry.first), *length);
  };
  // Everybody gets a turn: first the pipes after the last one, then the control endpoint, then the
  // others.
  const auto after_last = pipes_.upper_bound(Endpoint{last_address_});
  if (std::any_of(after_last, pipes_.end(), try_pipe)) {
    return true;
  }
  if (const auto length = next_control_packet()) {
    return put(0, *length);
  }
  return std::any_of(pipes_.begin(), after_last, try_pipe);
}

std::optional<std::size_t> UsbHost::next_control_packet() const {
  if (control_.empty()) {
    return std::nullopt;
  }
  const ControlTransfer& transfer = control_.front();
  if (transfer.stage == ControlTransfer::Stage::Setup) {
    return UsbController::SetupPacket{}.size();
  }
  if (controller_.readiness(control_address(transfer)) == Reply::NotNow) {
    return std::nullopt;
  }
  return transfer.stage == ControlTransfer::Stage::Data ? UsbController::kControlPacket : 0;
}

std::optional<std::size_t> UsbHost::next_packet(Endpoint endpoint, const Pipe& pipe) const {
  const std::uint8_t address = std::to_underlying(endpoint);
  if (pipe.restarting || controller_.readiness(address) != Reply::Ack) {
    return std::nullopt;
  }
  if (to_host(address)) {
    return not_reading_.contains(endpoint) ? std::nullopt : std::optional{pipe.packet_size};
  }
  return pipe.packets.empty() ? std::nullopt : std::optional{pipe.packets.front().size()};
}

std::uint8_t UsbHost::control_address(const ControlTransfer& transfer) {
  const bool reads = to_host(transfer.request.type) && transfer.request.length > 0;
  const bool data = transfer.stage == ControlTransfer::Stage::Data;
  return reads == data ? 0x80 : 0x00;
}

std::uint64_t UsbHost::duration(std::size_t length) const {
  // What goes along with the data: the token, the handshake and the gaps between them, in bytes.
  constexpr std::size_t kHighSpeedExtra = 55;
  constexpr std::size_t kFullSpeedExtra = 13;
  constexpr double kHighSpeedHz = 480e6;
  constexpr double kFullSpeedHz = 12e6;
  constexpr double kBits = 8;
  const bool high = speed_ == usb::Speed::High;
  const auto bytes = static_cast<double>(length + (high ? kHighSpeedExtra : kFullSpeedExtra));
  const double seconds = kBits * bytes / (high ? kHighSpeedHz : kFullSpeedHz);
  return static_cast<std::uint64_t>(probe_.clocks().cycles(seconds));
}

void UsbHost::end_packet(std::uint8_t address) {
  if (address == 0) {
    end_control_packet();
    return;
  }
  Pipe& pipe = pipes_.at(Endpoint{address});
  Reply reply{};
  if (to_host(address)) {
    Bytes packet;
    reply = controller_.take(address, packet, pipe.second);
    if (reply == Reply::Ack) {
      pipe.packets.push_back(std::move(packet));
    }
  } else {
    reply = controller_.give(address, pipe.packets.front(), pipe.second);
    if (reply == Reply::Ack) {
      pipe.packets.pop_front();
    }
  }
  if (reply == Reply::Ack) {
    pipe.second = !pipe.second;
  }
}

void UsbHost::end_control_packet() {
  using Stage = ControlTransfer::Stage;
  ControlTransfer& transfer = control_.front();
  const Request& request = transfer.request;
  if (transfer.stage == Stage::Setup) {
    UsbController::SetupPacket packet{};
    ByteWriter writer{packet};
    writer.u8(request.type);
    writer.u8(request.request);
    writer.u16(request.value);
    writer.u16(request.index);
    writer.u16(request.length);
    transfer.stage = request.length > 0 ? Stage::Data : Stage::Status;
    controller_.set_up(packet);
    return;
  }

  const std::uint8_t address = control_address(transfer);
  if (transfer.stage == Stage::Status) {
    Bytes nothing;
    const Reply reply = to_host(address) ? controller_.take(address, nothing, true)
                                         : controller_.give(address, {}, true);
    if (reply != Reply::NotNow) {
      finish_control(reply == Reply::Ack);
    }
    return;
  }

  const std::size_t before = transfer.moved;
  Reply reply{};
  if (to_host(address)) {
    reply = controller_.take(address, transfer.data, false);
    transfer.moved = transfer.data.size();
  } else {
    const auto rest = std::span{transfer.data}.subspan(transfer.moved);
    const auto packet = rest.first(std::min(rest.size(), UsbController::kControlPacket));
    reply = controller_.give(address, packet, false);
    transfer.moved += reply == Reply::Ack ? packet.size() : 0;
  }
  if (reply == Reply::Stall) {
    finish_control(false);
  } else if (reply == Reply::Ack && (transfer.moved - before < UsbController::kControlPacket ||
                                     transfer.moved >= request.length)) {
    transfer.stage = Stage::Status;
  }
}

void UsbHost::finish_control(bool accepted) {
  const ControlTransfer transfer = std::move(control_.front());
  control_.pop_front();
  if (transfer.done) {
    transfer.done({.accepted = accepted, .data = transfer.data});
  }
}

}  // namespace dseg::simulator
