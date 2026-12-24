/// CMSIS-DAP v2: Arm's standard debug probe protocol, one packet in, one packet out.

#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <string_view>

#include "chip/fault_log.hpp"
#include "core/byte_io.hpp"
#include "debug/pin_set.hpp"
#include "debug/session.hpp"
#include "debug/supply_commands.hpp"
#include "debug/trace_commands.hpp"

namespace dseg::debug {

class Dap {
 public:
  /// The largest request and answer on any connection: one high-speed bulk packet.
  static constexpr std::size_t kPacketSize = 512;
  /// Requests a host may send before it reads the first answer.
  static constexpr std::uint8_t kPacketCount = 4;

  struct Reply {
    /// 0 for a request that has no answer.
    std::size_t length;
    /// The host asked for the bootloader. Restart once the answer is out.
    bool enter_bootloader;
  };

  /// Everything but `start_report` has to outlive this object.
  Dap(Session& session, Trace& trace, board::TargetSupply& supply, std::string_view serial_number,
      const chip::StartReport& start_report)
      : session_{session},
        supply_{supply},
        trace_commands_{trace},
        supply_commands_{supply},
        serial_number_{serial_number},
        start_report_{start_report} {}

  /// Runs the commands in `request` and writes the answer to `response`. The size of `response`
  /// is what the probe tells the host about how large a packet may be, either way.
  [[nodiscard]] Reply handle(std::span<const std::uint8_t> request,
                             std::span<std::uint8_t> response);

 private:
  enum class Command : std::uint8_t {
    Info = 0x00,
    HostStatus = 0x01,
    Connect = 0x02,
    Disconnect = 0x03,
    TransferConfigure = 0x04,
    Transfer = 0x05,
    TransferBlock = 0x06,
    TransferAbort = 0x07,
    WriteAbort = 0x08,
    Delay = 0x09,
    ResetTarget = 0x0A,
    Pins = 0x10,
    Clock = 0x11,
    Sequence = 0x12,
    SwdConfigure = 0x13,
    JtagSequence = 0x14,
    JtagConfigure = 0x15,
    JtagIdcode = 0x16,
    SwdSequence = 0x1D,
    QueueCommands = 0x7E,
    ExecuteCommands = 0x7F,
    // The probe's own, in the range the standard leaves to vendors.
    EnterBootloader = 0x82,
    SwdSampling = 0x83,
    StartReport = 0x84,
  };

  enum class Status : std::uint8_t { Ok = 0x00, Error = 0xFF };

  /// Runs the command at the front of `request`.
  void run(core::ByteReader& request, core::ByteWriter& response);
  /// False if the command is unknown.
  bool dispatch(Command command, core::ByteReader& request, core::ByteWriter& response);

  // One function per command. Each starts by reading all of its fields, and does nothing if the
  // packet did not have them.
  void info(core::ByteReader& request, core::ByteWriter& response) const;
  static void host_status(core::ByteReader& request, core::ByteWriter& response);
  void connect(core::ByteReader& request, core::ByteWriter& response);
  void disconnect(core::ByteWriter& response);
  void configure_transfers(core::ByteReader& request, core::ByteWriter& response);
  void transfer(core::ByteReader& request, core::ByteWriter& response);
  void transfer_block(core::ByteReader& request, core::ByteWriter& response);
  void write_abort(core::ByteReader& request, core::ByteWriter& response);
  static void delay(core::ByteReader& request, core::ByteWriter& response);
  void reset_target(core::ByteWriter& response);
  void pins(core::ByteReader& request, core::ByteWriter& response);
  void set_clock(core::ByteReader& request, core::ByteWriter& response);
  void sequence(core::ByteReader& request, core::ByteWriter& response);
  void configure_swd(core::ByteReader& request, core::ByteWriter& response);
  void swd_sequence(core::ByteReader& request, core::ByteWriter& response);
  void configure_jtag(core::ByteReader& request, core::ByteWriter& response);
  void jtag_sequence(core::ByteReader& request, core::ByteWriter& response);
  void jtag_idcode(core::ByteReader& request, core::ByteWriter& response);
  void execute_commands(core::ByteReader& request, core::ByteWriter& response);
  void set_sampling(core::ByteReader& request, core::ByteWriter& response);
  void start_report(core::ByteWriter& response) const;

  /// The levels on the probe's side of the translators, and nRESET's as the ADC sees it: it
  /// follows the line within a few milliseconds.
  [[nodiscard]] PinSet read_pins() const;

  static void put(core::ByteWriter& response, Status status);

  Session& session_;
  const board::TargetSupply& supply_;
  TraceCommands trace_commands_;
  SupplyCommands supply_commands_;
  std::string_view serial_number_;
  chip::StartReport start_report_;
  std::size_t packet_size_ = kPacketSize;
  bool enter_bootloader_ = false;
  /// Inside `DAP_ExecuteCommands`. It does not nest: a packet full of it would recurse deeper
  /// than the stack goes.
  bool executing_ = false;
};

}  // namespace dseg::debug
