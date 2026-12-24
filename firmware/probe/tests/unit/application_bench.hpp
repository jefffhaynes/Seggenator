#pragma once

#include <chrono>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <optional>

#include "app/application.hpp"
#include "chip/clock_tree.hpp"
#include "simulator/running_probe.hpp"
#include "simulator/usb_host.hpp"
#include "usb/descriptors.hpp"

#include <doctest/doctest.h>

namespace dseg {

/// The whole firmware on a simulated probe, plugged into a simulated host.
class ApplicationBench {
 public:
  using Bytes = simulator::UsbHost::Bytes;

  explicit ApplicationBench(usb::Speed speed = usb::Speed::High) : host{probe.model, speed} {
    application.start();
    run_until([&] { return host.configured(); });
  }

  /// Runs the main loop until `done`, but not for ever.
  void run_until(std::predicate auto done) {
    constexpr int kMostPasses = 2'000'000;
    for (int pass = 0; !done(); ++pass) {
      REQUIRE(pass < kMostPasses);
      application.step();
    }
  }

  void run(std::chrono::milliseconds time) {
    const auto end = probe.model.now() +
                     (static_cast<std::uint64_t>(time.count()) * chip::ClockTree::kHclkHz / 1'000);
    run_until([&] { return probe.model.now() >= end; });
  }

  Bytes exchange(usb::Endpoint to, const Bytes& request, usb::Endpoint from) {
    host.send(to, request);
    std::optional<Bytes> answer;
    run_until([&] {
      answer = host.receive(from);
      return answer.has_value();
    });
    return *answer;
  }

  Bytes dap(const Bytes& request) {
    return exchange(usb::Endpoint::DapRequest, request, usb::Endpoint::DapAnswer);
  }
  Bytes native(const Bytes& frame) {
    return exchange(usb::Endpoint::NativeRequest, frame, usb::Endpoint::NativeAnswer);
  }

  /// A control request, sent to the end. It has `data` if it writes.
  simulator::UsbHost::Answer control(const simulator::UsbHost::Request& request,
                                     const Bytes& data = {}) {
    std::optional<simulator::UsbHost::Answer> answer;
    host.control(request, data, [&](const simulator::UsbHost::Answer& given) { answer = given; });
    run_until([&] { return answer.has_value(); });
    return *answer;
  }

  /// Everything that has come from an endpoint for a stream.
  Bytes take_stream(usb::Endpoint endpoint) {
    Bytes all;
    while (const auto transfer = host.receive(endpoint)) {
      all.insert(all.end(), transfer->begin(), transfer->end());
    }
    return all;
  }

  /// `count` bytes in which a missing or a repeated one shows.
  static Bytes pattern(std::size_t count) {
    Bytes bytes(count);
    std::uint32_t value = 1;
    for (std::uint8_t& byte : bytes) {
      value = (value * 1'103'515'245) + 12'345;
      byte = static_cast<std::uint8_t>(value >> 16);
    }
    return bytes;
  }

  simulator::RunningProbe probe;
  simulator::UsbHost host;
  app::Application application{probe.unique_id(), {}};
};

}  // namespace dseg
