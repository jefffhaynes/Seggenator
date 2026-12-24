#include "simulator/usb_host.hpp"

#include <algorithm>
#include <bit>
#include <format>
#include <iterator>
#include <utility>

#include "core/byte_io.hpp"
#include "simulator/failure.hpp"
#include "usb/stack.hpp"

namespace dseg::simulator {
namespace {

using usb::Endpoint;
using usb::Interface;

constinit thread_local UsbHost* current_host = nullptr;

}  // namespace

UsbHost::UsbHost(usb::Speed speed)
    : speed_{speed},
      packet_size_{usb::Descriptors::bulk_packet_size(speed)},
      previous_{std::exchange(current_host, this)} {}

UsbHost::~UsbHost() { current_host = previous_; }

UsbHost& UsbHost::current() {
  if (current_host == nullptr) {
    throw Failure{"the firmware used USB, but the test has no host"};
  }
  return *current_host;
}

void UsbHost::send(Endpoint endpoint, std::span<const std::uint8_t> data) {
  auto& packets = pipes_[endpoint].packets;
  do {
    const auto packet = data.first(std::min(data.size(), packet_size_));
    packets.emplace_back(packet.begin(), packet.end());
    data = data.subspan(packet.size());
  } while (!data.empty());
}

std::size_t UsbHost::unsent(Endpoint endpoint) const {
  const auto pipe = pipes_.find(endpoint);
  return pipe == pipes_.end() ? 0 : pipe->second.packets.size();
}

std::optional<UsbHost::Bytes> UsbHost::receive(Endpoint endpoint, std::size_t most) {
  auto& packets = pipes_[endpoint].packets;
  std::size_t length = 0;
  const auto last = std::ranges::find_if(packets, [&](const Bytes& packet) {
    length += packet.size();
    return packet.size() < packet_size_ || length >= most;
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
}

void UsbHost::set_serial_rate(std::uint32_t hz) { new_serial_rate_ = hz; }

std::uint32_t UsbHost::serial_rate(usb::Device& device) {
  return core::ByteReader{device.serial().line_coding()}.u32();
}

void UsbHost::poll(usb::Device& device) {
  if (plugged_in_ != configured_) {
    device.reset();
    pipes_.clear();
    configured_ = plugged_in_;
    if (plugged_in_) {
      configure(device);
    }
  }
  if (!configured_) {
    return;
  }
  if (const auto hz = std::exchange(new_serial_rate_, std::nullopt)) {
    core::ByteWriter{device.serial().line_coding()}.u32(*hz);
    device.serial().line_coding_written();
  }
  while (move_data(device)) {
  }
}

bool UsbHost::transfer(Endpoint endpoint, std::span<std::uint8_t> data) {
  if (!configured_) {
    return false;
  }
  Pipe& pipe = pipes_[endpoint];
  if (pipe.buffer) {
    throw Failure{
        std::format("endpoint {:#04x} was given a second transfer", std::to_underlying(endpoint))};
  }
  if (std::bit_cast<std::uintptr_t>(data.data()) % 4 != 0) {
    throw Failure{"the USB controller was given a buffer that is not aligned"};
  }
  pipe.buffer = data;
  pipe.filled = 0;
  return true;
}

void UsbHost::configure(usb::Device& device) {
  for (std::uint8_t number = 0; number < std::to_underlying(Interface::Count); ++number) {
    const Interface first{number};
    if (first == Interface::DfuRuntime || usb::Descriptors::function_length(first) == 0) {
      continue;
    }
    if (!device.opened(first, speed_)) {
      throw Failure{std::format("interface {} did not open", number)};
    }
  }
}

bool UsbHost::move_data(usb::Device& device) {
  constexpr std::uint8_t kToHost = 0x80;
  // Which endpoints there are does not change, but their transfers do while the probe hears of it.
  for (auto& [endpoint, pipe] : pipes_) {
    if (!pipe.buffer) {
      continue;
    }
    if ((std::to_underlying(endpoint) & kToHost) != 0) {
      if (not_reading_.contains(endpoint)) {
        continue;
      }
      collect(pipe);
    } else if (!deliver(pipe)) {
      continue;
    }
    pipe.buffer.reset();
    device.transfer_done(endpoint, pipe.filled);
    return true;
  }
  return false;
}

bool UsbHost::deliver(Pipe& pipe) const {
  while (!pipe.packets.empty()) {
    const Bytes packet = std::move(pipe.packets.front());
    pipe.packets.pop_front();
    if (packet.size() > pipe.buffer->size() - pipe.filled) {
      throw Failure{"a packet did not fit in the probe's buffer"};
    }
    std::ranges::copy(packet, pipe.buffer->subspan(pipe.filled).begin());
    pipe.filled += packet.size();
    if (packet.size() < packet_size_ || pipe.filled == pipe.buffer->size()) {
      return true;
    }
  }
  return false;
}

void UsbHost::collect(Pipe& pipe) const {
  std::span<const std::uint8_t> data = *pipe.buffer;
  pipe.filled = data.size();
  do {
    const auto packet = data.first(std::min(data.size(), packet_size_));
    pipe.packets.emplace_back(packet.begin(), packet.end());
    data = data.subspan(packet.size());
  } while (!data.empty());
}

}  // namespace dseg::simulator

namespace dseg::usb {

using simulator::UsbHost;

// The host is there or not, whatever the device does.
// NOLINTBEGIN(readability-convert-member-functions-to-static)

bool Device::start() { return true; }

void Device::poll() { UsbHost::current().poll(*this); }

bool Device::configured() const { return UsbHost::current().configured(); }

// NOLINTEND(readability-convert-member-functions-to-static)

bool Stack::transfer(Endpoint endpoint, std::span<std::uint8_t> data) {
  return UsbHost::current().transfer(endpoint, data);
}

}  // namespace dseg::usb
