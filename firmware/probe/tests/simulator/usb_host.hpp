#pragma once

#include <cstddef>
#include <cstdint>
#include <deque>
#include <functional>
#include <map>
#include <optional>
#include <set>
#include <span>
#include <vector>

#include "simulator/probe_model.hpp"
#include "simulator/usb_controller.hpp"
#include "simulator/usb_port.hpp"
#include "usb/descriptors.hpp"

namespace dseg::simulator {

/// A computer with the probe on its USB port, packet by packet. It finds the probe as computers do:
/// it resets the bus, reads the descriptors and turns the configuration on. From then on it moves
/// data for the programs that run on it.
///
/// The probe's end is the real USB stack, on `UsbController`. Packets take as long as they do on a
/// bus with nothing else on it, and the firmware gets an interrupt after each transfer.
class UsbHost final : public UsbPort {
 public:
  using Bytes = std::vector<std::uint8_t>;

  /// A control request. `length` is how much the host wants to read, or sends.
  struct Request {
    std::uint8_t type;
    std::uint8_t request;
    std::uint16_t value;
    std::uint16_t index;
    std::uint16_t length;
  };

  struct Answer {
    /// False if the device refused the request.
    bool accepted;
    Bytes data;
  };

  /// Plugs `probe` in. `probe` has to outlive this object, and what runs on it must use USB no
  /// longer than this object lives.
  explicit UsbHost(ProbeModel& probe, usb::Speed speed = usb::Speed::High);
  ~UsbHost() override;
  UsbHost(const UsbHost&) = delete;
  UsbHost& operator=(const UsbHost&) = delete;

  /// Whether the host has got to know the probe, which it does by itself once the probe has
  /// connected, and has turned its configuration on.
  [[nodiscard]] bool configured() const { return configured_; }
  /// Whether nothing can move until a program or the probe does something.
  [[nodiscard]] bool idle() const {
    return bus_ == Bus::Running && idle_ && !news() && control_.empty();
  }

  /// Starts a transfer to the probe: one or more packets, the last of which may be full.
  void send(usb::Endpoint endpoint, std::span<const std::uint8_t> data);
  /// How many packets the probe has not taken yet.
  [[nodiscard]] std::size_t unsent(usb::Endpoint endpoint) const;

  /// Takes the next transfer from the probe that has ended: with a packet that is not full, or
  /// because `most` bytes have arrived.
  [[nodiscard]] std::optional<Bytes> receive(usb::Endpoint endpoint, std::size_t most = 16'384);

  /// Stops or resumes asking the probe for data, as when a program closes or opens the port.
  void set_reading(usb::Endpoint endpoint, bool reading);

  /// Queues a control request, with `data` if it writes. `done` gets the answer.
  void control(const Request& request, Bytes data = {},
               std::function<void(const Answer&)> done = {});

  /// Asks the probe for another serial port rate, with one stop bit, no parity and 8 data bits.
  void set_serial_rate(std::uint32_t hz);

  /// What a program does to get an endpoint, or all of an interface's, into a known state: clears
  /// the halt, or chooses the interface's only setting. Nothing moves on the endpoint meanwhile,
  /// and what the program has not read is dropped.
  void clear_halt(usb::Endpoint endpoint);
  void select(usb::Interface interface);
  /// Halts an endpoint, as test programs do.
  void halt(usb::Endpoint endpoint);

  /// Takes the probe off the bus, which keeps its power, as it does when the target feeds it. All
  /// that a device can tell is that the bus has gone quiet.
  void unplug();
  void plug_in();
  /// Goes to sleep, which looks the same to the probe, or wakes up again.
  void suspend();
  void resume();
  /// Resets the bus and starts afresh.
  void reset();

  // UsbPort
  [[nodiscard]] bool due(std::uint64_t now) const override;
  void advance(std::uint64_t now) override;

 private:
  /// What the host does with an endpoint.
  struct Pipe {
    std::size_t packet_size = 0;
    /// Packets on their way, in the endpoint's direction.
    std::deque<Bytes> packets;
    /// The next packet is the second of the two that take turns.
    bool second = false;
    std::uint8_t interface = 0;
    /// The host is making it start over.
    bool restarting = false;
  };

  struct ControlTransfer {
    Request request;
    Bytes data;
    std::function<void(const Answer&)> done;
    enum class Stage : std::uint8_t { Setup, Data, Status } stage = Stage::Setup;
    /// How much of the data has been moved.
    std::size_t moved = 0;
  };

  /// A packet on the bus.
  struct Packet {
    /// The control endpoint's, or one of the pipes'.
    std::uint8_t address;
    std::uint64_t ends_at;
  };

  enum class Bus : std::uint8_t { Unplugged, Waiting, Resetting, Running, Suspended };

  [[nodiscard]] static bool to_host(std::uint8_t address) { return (address & 0x80U) != 0; }

  /// Something has changed on the host's side, so that packets may move again.
  void wake() { woken_ = true; }
  /// Whether something has changed on either side since no packet could move.
  [[nodiscard]] bool news() const { return woken_ || controller_.changes() != changes_seen_; }
  /// Forgets everything about the device.
  void forget();

  void begin_reset(std::uint64_t now);
  void end_reset();
  /// Gets to know the device after a reset.
  void enumerate();
  void read_configuration(const Answer& header);
  void open_pipes(std::span<const std::uint8_t> configuration);
  /// Sends `request`, which makes the pipes that `chosen` picks start over on the probe's side, and
  /// does the same on the host's.
  void restart_pipes(const Request& request,
                     const std::function<bool(usb::Endpoint, const Pipe&)>& chosen);
  /// The same as `control`, for what a device may not refuse.
  void require(const Request& request, std::function<void(const Answer&)> done);

  /// Puts the next packet on the bus. False if there is none that can move.
  bool start_packet();
  /// How many bytes the next packet on an endpoint has, or nothing if it can't move now.
  [[nodiscard]] std::optional<std::size_t> next_control_packet() const;
  [[nodiscard]] std::optional<std::size_t> next_packet(usb::Endpoint endpoint,
                                                       const Pipe& pipe) const;
  /// The endpoint that the control transfer uses in its current stage.
  [[nodiscard]] static std::uint8_t control_address(const ControlTransfer& transfer);
  /// How long a packet with `length` bytes of data takes, in core clock cycles.
  [[nodiscard]] std::uint64_t duration(std::size_t length) const;

  void end_packet(std::uint8_t address);
  void end_control_packet();
  void finish_control(bool accepted);

  ProbeModel& probe_;
  usb::Speed speed_;
  UsbController controller_;
  Bus bus_ = Bus::Waiting;
  /// While `bus_` is `Resetting`.
  std::uint64_t reset_ends_at_ = 0;
  bool configured_ = false;

  std::map<usb::Endpoint, Pipe> pipes_;
  /// The endpoint after which it is the next one's turn.
  std::uint8_t last_address_ = 0;
  std::set<usb::Endpoint> not_reading_;
  std::deque<ControlTransfer> control_;

  std::optional<Packet> packet_;
  /// Since when the bus has been free.
  std::uint64_t free_since_ = 0;
  /// No packet could move the last time that somebody looked, and what the device had done by then.
  bool idle_ = false;
  std::uint32_t changes_seen_ = 0;
  bool woken_ = false;
};

}  // namespace dseg::simulator
