#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <mutex>
#include <optional>
#include <span>
#include <vector>

#include "simulator/clock_model.hpp"
#include "usb/descriptors.hpp"

namespace dseg::simulator {

/// The chip's USB controller as TinyUSB sees it: its endpoints, and the events that it reports. The
/// registers are left out, because the driver for them is TinyUSB's own.
///
/// TinyUSB has one state for the whole process. So there is only one of these at a time, and a
/// thread that wants another waits until the first one has gone.
class UsbController {
 public:
  using Bytes = std::vector<std::uint8_t>;
  using SetupPacket = std::array<std::uint8_t, 8>;

  /// How the device answers a packet.
  enum class Reply : std::uint8_t { Ack, NotNow, Stall };

  /// The largest packet of the control endpoint.
  static constexpr std::size_t kControlPacket = 64;

  /// `clocks` has to outlive this object.
  explicit UsbController(const ClockModel& clocks);
  ~UsbController();
  UsbController(const UsbController&) = delete;
  UsbController& operator=(const UsbController&) = delete;

  /// The one in use. Throws if there is none, which is a mistake in the test.
  [[nodiscard]] static UsbController& current();

  // The bus's side. Everything that happens here interrupts the program, so do it only while
  // `interrupt_on`.

  /// Whether the device shows itself on the bus.
  [[nodiscard]] bool connected() const { return connected_; }
  [[nodiscard]] bool interrupt_on() const { return interrupt_on_; }
  /// Differs from last time if the device has done something with an endpoint since.
  [[nodiscard]] std::uint32_t changes() const { return changes_; }

  void begin_reset();
  /// The reset is over, and the bus runs at `speed` from now on.
  void end_reset(usb::Speed speed);
  void suspend();
  void resume();

  /// Whether the device would take a packet for an OUT endpoint, or has one for an IN endpoint.
  /// Endpoints are named by their addresses, and the control endpoint is 0x00 and 0x80.
  [[nodiscard]] Reply readiness(std::uint8_t address) const;
  /// The start of a control transfer. The device can't refuse it.
  void set_up(const SetupPacket& packet);
  /// Gives the device a packet. `second` is which one of two that take turns: the device drops
  /// one that it takes for a repetition, which is a `Failure` here, because data gets lost.
  [[nodiscard]] Reply give(std::uint8_t address, std::span<const std::uint8_t> packet, bool second);
  /// Takes a packet from the device, if the reply is `Ack`, and adds it to `packet`.
  [[nodiscard]] Reply take(std::uint8_t address, Bytes& packet, bool second);

  // The device's side: what TinyUSB calls.

  void connect();
  void disconnect();
  void set_interrupt(bool on) { interrupt_on_ = on; }
  void open(std::uint8_t address, std::size_t packet_size);
  void close(std::uint8_t address);
  void close_all();
  void start_transfer(std::uint8_t address, std::span<std::uint8_t> buffer);
  void stall(std::uint8_t address);
  void clear_stall(std::uint8_t address);

 private:
  struct Transfer {
    std::span<std::uint8_t> buffer;
    std::size_t done = 0;
  };

  struct Endpoint {
    /// 0 while it is closed.
    std::size_t packet_size = 0;
    bool stalled = false;
    /// The next packet is the second of the two that take turns.
    bool second = false;
    std::optional<Transfer> transfer;
  };

  [[nodiscard]] static bool to_host(std::uint8_t address) { return (address & 0x80U) != 0; }
  [[nodiscard]] static std::uint8_t number(std::uint8_t address) { return address & 0x7FU; }
  [[nodiscard]] Endpoint& endpoint(std::uint8_t address);
  [[nodiscard]] const Endpoint& endpoint(std::uint8_t address) const;
  void open_control_endpoint();
  /// Checks a packet's turn, and moves on to the next one's.
  static void count_packet(std::uint8_t address, Endpoint& endpoint, bool second);
  /// Moves a transfer on by a packet of `length` bytes, and reports its end.
  static void move_on(std::uint8_t address, Endpoint& endpoint, std::size_t length);

  const ClockModel& clocks_;
  std::unique_lock<std::mutex> only_one_;
  bool connected_ = false;
  bool interrupt_on_ = false;
  std::uint32_t changes_ = 0;
  std::array<Endpoint, 16> out_;
  std::array<Endpoint, 16> in_;
};

}  // namespace dseg::simulator
