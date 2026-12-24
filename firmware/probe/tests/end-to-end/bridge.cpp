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

#include "debug/dap.hpp"
#include "simulator/running_probe.hpp"
#include "simulator/swd_target.hpp"

namespace {

using namespace dseg;

/// "Nobody drives the line", next to 0 and 1.
constexpr int kReleased = -1;

/// The target, on the other side of the interface.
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

struct SimulatedProbe {
  explicit SimulatedProbe(const CallbackTarget::Callbacks& callbacks) : target{callbacks} {}

  CallbackTarget target;
  simulator::RunningProbe probe{&target};
  debug::Session session;
  debug::Dap dap{session, "0123456789ABCDEF01234567", {}};
  std::string error;
};

}  // namespace

extern "C" {

SimulatedProbe* probe_create(CallbackTarget::Callbacks target) {
  return std::make_unique<SimulatedProbe>(target).release();
}

void probe_destroy(SimulatedProbe* probe) { const std::unique_ptr<SimulatedProbe> owner{probe}; }

/// Hands the firmware a request packet and copies its answer to `response`. Returns the answer's
/// length, or -1 if the firmware mistreated the hardware (see `probe_error`).
std::ptrdiff_t probe_exchange(SimulatedProbe* probe, const std::uint8_t* request,
                              std::size_t request_length, std::uint8_t* response,
                              std::size_t response_size) {
  try {
    const auto reply = probe->dap.handle({request, request_length}, {response, response_size});
    return static_cast<std::ptrdiff_t>(reply.length);
  } catch (const std::exception& failure) {
    probe->error = failure.what();
    return -1;
  }
}

const char* probe_error(const SimulatedProbe* probe) { return probe->error.c_str(); }

void probe_set_round_trip(SimulatedProbe* probe, std::uint64_t cycles) {
  probe->probe.model.set_round_trip(cycles);
}

/// Core clock cycles that have passed for the firmware.
std::uint64_t probe_now(const SimulatedProbe* probe) { return probe->probe.model.now(); }

}  // extern "C"
