#include "usb/dap_interface.hpp"

#include <algorithm>
#include <array>
#include <cstdint>
#include <span>
#include <vector>

#include "simulator/running_probe.hpp"
#include "simulator/usb_host.hpp"
#include "usb/device.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using simulator::UsbHost;
using usb::Endpoint;

namespace {

using Bytes = std::vector<std::uint8_t>;

/// The interface between a host and somebody who answers the requests.
class Bench {
 public:
  explicit Bench(usb::Speed speed = usb::Speed::High) : host{probe.model, speed} {
    REQUIRE(device.start());
    settle();
  }

  /// Runs the device until nothing moves on the bus any more, and it has seen what has.
  void settle() {
    constexpr int kMostPasses = 1'000'000;
    int pass = 0;
    for (int quiet = 0; quiet < 2; ++pass) {
      REQUIRE(pass < kMostPasses);
      device.poll();
      probe.model.spin(10);
      quiet = host.idle() ? quiet + 1 : 0;
    }
  }

  void send(const Bytes& request) {
    host.send(Endpoint::DapRequest, request);
    settle();
  }

  /// Answers the oldest request with its first byte repeated `length` times.
  void answer(std::size_t length) {
    const auto request = interface.request();
    REQUIRE(request.has_value());
    std::ranges::fill(interface.answer_buffer().first(length), request->front());
    interface.answer(length);
  }

  /// What the host has once everything has moved.
  std::optional<Bytes> receive() {
    settle();
    return host.receive(Endpoint::DapAnswer, interface.answer_buffer().size());
  }

  simulator::RunningProbe probe;
  UsbHost host;
  usb::Device device{"0123456789ABCDEF01234567"};
  usb::DapInterface& interface = device.dap();
};

}  // namespace

TEST_CASE("a host may send every request it is allowed before it reads an answer") {
  Bench bench;
  CHECK_FALSE(bench.interface.request().has_value());

  constexpr std::uint8_t kAllowed = debug::Dap::kPacketCount;
  for (std::uint8_t number = 1; number <= kAllowed; ++number) {
    bench.send(Bytes(number, number));
    CHECK(bench.host.unsent(Endpoint::DapRequest) == 0);
  }
  bench.send({0xFF});
  CHECK(bench.host.unsent(Endpoint::DapRequest) == 1);

  for (std::uint8_t number = 1; number <= kAllowed; ++number) {
    REQUIRE(bench.interface.request().has_value());
    CHECK(bench.interface.request()->size() == number);
    bench.answer(4);
    // The next request waits until this answer has left its buffer.
    CHECK_FALSE(bench.interface.request().has_value());
    CHECK(bench.receive() == Bytes(4, number));
  }
  CHECK(bench.host.unsent(Endpoint::DapRequest) == 0);
  REQUIRE(bench.interface.request().has_value());
  CHECK(bench.interface.request()->front() == 0xFF);
}

TEST_CASE("a request without an answer makes way for the next") {
  Bench bench;
  bench.send({7});
  bench.interface.answer(0);
  CHECK_FALSE(bench.receive().has_value());
  bench.send({8});
  CHECK(bench.interface.request().has_value());
}

TEST_CASE("requests and answers are single packets of the bus at either speed") {
  for (const usb::Speed speed : {usb::Speed::High, usb::Speed::Full}) {
    const std::size_t packet_size = usb::Descriptors::bulk_packet_size(speed);
    CAPTURE(packet_size);
    Bench bench{speed};
    CHECK(bench.interface.answer_buffer().size() == packet_size);

    // The host sends nothing after a request that fills its packet.
    bench.send(Bytes(packet_size, 1));
    REQUIRE(bench.interface.request().has_value());
    CHECK(bench.interface.request()->size() == packet_size);
    bench.answer(packet_size);
    CHECK(bench.receive() == Bytes(packet_size, 1));
    CHECK_FALSE(bench.receive().has_value());
  }
}

TEST_CASE("a bus reset forgets everything, and the next host starts afresh") {
  Bench bench;
  bench.send({1});
  bench.send({2});
  bench.answer(4);

  bench.host.reset();
  bench.settle();
  CHECK_FALSE(bench.interface.request().has_value());
  bench.send({3});
  bench.answer(1);
  CHECK(bench.receive() == Bytes{3});
}
