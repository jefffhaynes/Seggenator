#pragma once

#include <cstdint>

#include "core/byte_io.hpp"
#include "debug/trace.hpp"

namespace dseg::debug {

/// CMSIS-DAP's commands for trace, `DAP_SWO_*`.
class TraceCommands {
 public:
  /// `trace` has to outlive this object.
  explicit TraceCommands(Trace& trace) : trace_{trace} {}

  /// Runs the command `id`, whose byte has been taken off `request` and put into `response`.
  /// False if it is not one of these.
  [[nodiscard]] bool run(std::uint8_t id, core::ByteReader& request, core::ByteWriter& response);

 private:
  enum class Command : std::uint8_t {
    Transport = 0x17,
    Mode = 0x18,
    Baudrate = 0x19,
    Control = 0x1A,
    Status = 0x1B,
    Data = 0x1C,
    ExtendedStatus = 0x1E,
  };

  // As in `Dap`, each reads all of its fields first and does nothing if they were not all there.
  void set_transport(core::ByteReader& request, core::ByteWriter& response);
  void set_mode(core::ByteReader& request, core::ByteWriter& response);
  void set_rate(core::ByteReader& request, core::ByteWriter& response);
  void control(core::ByteReader& request, core::ByteWriter& response);
  void status(core::ByteWriter& response);
  void data(core::ByteReader& request, core::ByteWriter& response);
  void extended_status(core::ByteReader& request, core::ByteWriter& response);

  /// The status byte. An overrun is reported once, so ask for it after everything that could
  /// notice one.
  [[nodiscard]] std::uint8_t take_status();

  Trace& trace_;
};

}  // namespace dseg::debug
