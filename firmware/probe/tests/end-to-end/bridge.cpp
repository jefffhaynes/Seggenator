/// The C interface through which the end-to-end tests, which are in Rust, run the firmware on a
/// simulated probe. `src/lib.rs` has the other side.

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <exception>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <utility>
#include <variant>

#include "app/application.hpp"
#include "simulator/jtag_target.hpp"
#include "simulator/running_probe.hpp"
#include "simulator/swd_target.hpp"
#include "simulator/usb_host.hpp"

namespace {

using namespace dseg;

/// "Nobody drives the line", next to 0 and 1.
constexpr int kReleased = -1;

/// A target that speaks SWD, on the other side of the interface.
class CallbackTarget final : public simulator::SwdTarget {
 public:
  struct Callbacks {
    void* context;
    /// SWCLK rose with the probe driving SWDIO to this level.
    void (*clock_rose)(void* context, int probe);
    /// The level the target drives SWDIO to.
    int (*driving)(void* context);
    /// The probe pulled the target's nRESET low (1) or let go of it (0).
    void (*reset_changed)(void* context, int asserted);
  };

  explicit CallbackTarget(const Callbacks& callbacks) : callbacks_{callbacks} {}

  void clock_rose(std::optional<bool> probe) override {
    callbacks_.clock_rose(callbacks_.context, probe ? static_cast<int>(*probe) : kReleased);
  }

  [[nodiscard]] std::optional<bool> driving() const override {
    const int level = callbacks_.driving(callbacks_.context);
    return level == kReleased ? std::nullopt : std::optional{level != 0};
  }

  void reset_changed(bool asserted) override {
    callbacks_.reset_changed(callbacks_.context, static_cast<int>(asserted));
  }

 private:
  Callbacks callbacks_;
};

/// A target that speaks JTAG, on the other side of the interface.
class CallbackChain final : public simulator::JtagTarget {
 public:
  struct Callbacks {
    void* context;
    /// TCK rose with TMS and TDI at these levels.
    void (*clock_rose)(void* context, int mode_select, int data);
    /// The level that TDO takes if TCK falls now.
    int (*data_out)(void* context);
    /// The probe pulled the target's nRESET low (1) or let go of it (0).
    void (*reset_changed)(void* context, int asserted);
  };

  explicit CallbackChain(const Callbacks& callbacks) : callbacks_{callbacks} {}

  void clock_rose(bool mode_select, bool data) override {
    callbacks_.clock_rose(callbacks_.context, static_cast<int>(mode_select),
                          static_cast<int>(data));
  }

  [[nodiscard]] bool data_out() const override {
    return callbacks_.data_out(callbacks_.context) != 0;
  }

  void reset_changed(bool asserted) override {
    callbacks_.reset_changed(callbacks_.context, static_cast<int>(asserted));
  }

 private:
  Callbacks callbacks_;
};

struct SimulatedProbe {
  explicit SimulatedProbe(const CallbackTarget::Callbacks& callbacks)
      : target{std::in_place_type<CallbackTarget>, callbacks},
        probe{&std::get<CallbackTarget>(target)} {
    plug_in();
  }
  explicit SimulatedProbe(const CallbackChain::Callbacks& callbacks)
      : target{std::in_place_type<CallbackChain>, callbacks},
        probe{&std::get<CallbackChain>(target)} {
    plug_in();
  }

  /// Sends the firmware a request over USB and copies its answer to `response`. Returns the
  /// answer's length: 0 if there is none, or -1 if the firmware mistreated the hardware.
  std::ptrdiff_t exchange(usb::Endpoint to, std::span<const std::uint8_t> request,
                          usb::Endpoint from, std::span<std::uint8_t> response) {
    // The firmware works on a request in the pass of its main loop that finds it, so nothing comes
    // any more once nothing has moved on the bus for a few passes.
    constexpr int kQuietPasses = 3;
    try {
      host.send(to, request);
      for (int quiet = 0; quiet < kQuietPasses;) {
        application.step();
        if (const auto answer = host.receive(from, response.size())) {
          std::ranges::copy(*answer, response.begin());
          return static_cast<std::ptrdiff_t>(answer->size());
        }
        quiet = host.idle() ? quiet + 1 : 0;
      }
      return 0;
    } catch (const std::exception& failure) {
      error = failure.what();
      return -1;
    }
  }

  void plug_in() {
    application.start();
    while (!host.configured()) {
      application.step();
    }
  }

  std::variant<CallbackTarget, CallbackChain> target;
  simulator::RunningProbe probe;
  simulator::UsbHost host{probe.model};
  app::Application application{probe.unique_id(), {}};
  std::string error;
};

}  // namespace

extern "C" {

SimulatedProbe* probe_create(CallbackTarget::Callbacks target) {
  return std::make_unique<SimulatedProbe>(target).release();
}

SimulatedProbe* probe_create_jtag(CallbackChain::Callbacks target) {
  return std::make_unique<SimulatedProbe>(target).release();
}

void probe_destroy(SimulatedProbe* probe) { const std::unique_ptr<SimulatedProbe> owner{probe}; }

/// Hands the firmware a CMSIS-DAP request and copies its answer to `response`. Returns the answer's
/// length, 0 if there is none, or -1 if the firmware mistreated the hardware (see `probe_error`).
std::ptrdiff_t probe_exchange(SimulatedProbe* probe, const std::uint8_t* request,
                              std::size_t request_length, std::uint8_t* response,
                              std::size_t response_size) {
  return probe->exchange(usb::Endpoint::DapRequest, {request, request_length},
                         usb::Endpoint::DapAnswer, {response, response_size});
}

/// The same for a frame of dseg's own protocol.
std::ptrdiff_t probe_exchange_native(SimulatedProbe* probe, const std::uint8_t* request,
                                     std::size_t request_length, std::uint8_t* response,
                                     std::size_t response_size) {
  return probe->exchange(usb::Endpoint::NativeRequest, {request, request_length},
                         usb::Endpoint::NativeAnswer, {response, response_size});
}

const char* probe_error(const SimulatedProbe* probe) { return probe->error.c_str(); }

void probe_set_round_trip(SimulatedProbe* probe, std::uint32_t nanoseconds) {
  probe->probe.model.set_round_trip(std::chrono::nanoseconds{nanoseconds});
}

/// Core clock cycles that have passed for the firmware.
std::uint64_t probe_now(const SimulatedProbe* probe) { return probe->probe.model.now(); }

}  // extern "C"
