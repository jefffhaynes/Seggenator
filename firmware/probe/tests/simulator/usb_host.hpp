#pragma once

#include <cstddef>
#include <cstdint>
#include <deque>
#include <map>
#include <optional>
#include <set>
#include <span>
#include <vector>

#include "usb/descriptors.hpp"
#include "usb/device.hpp"

namespace dseg::simulator {

/// A computer with the probe on its USB port, from the packets up. It takes the place of the USB
/// stack: `usb::Stack` and the stack's part of `usb::Device` lead here in the PC build.
///
/// As on the chip, the firmware hears of what has happened only from `Device::poll`.
class UsbHost {
 public:
  using Bytes = std::vector<std::uint8_t>;

  /// Becomes the host of the probe that this thread simulates, until it goes.
  explicit UsbHost(usb::Speed speed = usb::Speed::High);
  ~UsbHost();
  UsbHost(const UsbHost&) = delete;
  UsbHost& operator=(const UsbHost&) = delete;

  /// Starts a transfer to the probe: one or more packets, the last of which may be full.
  void send(usb::Endpoint endpoint, std::span<const std::uint8_t> data);
  /// How many packets the probe has not taken yet.
  [[nodiscard]] std::size_t unsent(usb::Endpoint endpoint) const;

  /// Takes the next transfer from the probe that has ended: with a packet that is not full, or
  /// because `most` bytes have arrived.
  [[nodiscard]] std::optional<Bytes> receive(usb::Endpoint endpoint, std::size_t most = 16'384);

  /// Stops or resumes asking the probe for data, as when a program closes or opens the port.
  void set_reading(usb::Endpoint endpoint, bool reading);

  /// Asks the probe for another serial port rate, and for the one it has.
  void set_serial_rate(std::uint32_t hz);
  [[nodiscard]] static std::uint32_t serial_rate(usb::Device& device);

  void unplug() { plugged_in_ = false; }
  void plug_in() { plugged_in_ = true; }

  // The probe's end.

  /// The host in use. Throws if there is none, which is a mistake in the test.
  [[nodiscard]] static UsbHost& current();
  void poll(usb::Device& device);
  [[nodiscard]] bool configured() const { return configured_; }
  /// See `usb::Stack::transfer`.
  [[nodiscard]] bool transfer(usb::Endpoint endpoint, std::span<std::uint8_t> data);

 private:
  struct Pipe {
    /// Packets on their way, in the endpoint's direction.
    std::deque<Bytes> packets;
    /// The probe's buffer, while it has a transfer going, and how much of it is filled.
    std::optional<std::span<std::uint8_t>> buffer;
    std::size_t filled = 0;
  };

  void configure(usb::Device& device);
  /// Ends the probe's transfers that can end now. False if there were none.
  bool move_data(usb::Device& device);
  [[nodiscard]] bool deliver(Pipe& pipe) const;
  void collect(Pipe& pipe) const;

  usb::Speed speed_;
  std::size_t packet_size_;
  bool plugged_in_ = true;
  bool configured_ = false;
  std::map<usb::Endpoint, Pipe> pipes_;
  std::set<usb::Endpoint> not_reading_;
  std::optional<std::uint32_t> new_serial_rate_;
  UsbHost* previous_;
};

}  // namespace dseg::simulator
