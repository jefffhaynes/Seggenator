#include "usb/dap_interface.hpp"

#include <algorithm>
#include <array>
#include <cstdint>
#include <optional>
#include <span>
#include <utility>
#include <vector>

#include "usb/stack.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using usb::DapInterface;
using usb::Endpoint;

namespace {

/// The host's end of the endpoints: remembers the transfer each one waits on.
class Host {
 public:
  /// Sends a request if the probe is ready to take one.
  static bool send(DapInterface& interface, std::span<const std::uint8_t> request) {
    if (!listening) {
      return false;
    }
    const auto room = *std::exchange(listening, std::nullopt);
    std::ranges::copy(request, room.begin());
    interface.request_arrived(request.size());
    return true;
  }

  /// Collects the packet that the probe has put up.
  static std::optional<std::vector<std::uint8_t>> receive(DapInterface& interface) {
    if (!sending) {
      return std::nullopt;
    }
    const auto data = *std::exchange(sending, std::nullopt);
    std::vector<std::uint8_t> packet(data.begin(), data.end());
    interface.answer_sent();
    return packet;
  }

  static void unplug() {
    listening.reset();
    sending.reset();
  }

  static inline std::optional<std::span<std::uint8_t>> listening;
  static inline std::optional<std::span<std::uint8_t>> sending;
};

/// What runs the commands, on the other side of the interface.
class Probe {
 public:
  /// Answers the oldest request with its first byte repeated `length` times.
  static void answer(DapInterface& interface, std::size_t length) {
    const auto request = interface.request();
    REQUIRE(request.has_value());
    std::ranges::fill(interface.answer_buffer().first(length), request->front());
    interface.answer(length);
  }
};

}  // namespace

bool usb::Stack::transfer(Endpoint endpoint, std::span<std::uint8_t> data) {
  auto& slot = endpoint == Endpoint::DapRequest ? Host::listening : Host::sending;
  REQUIRE_FALSE(slot.has_value());
  slot = data;
  return true;
}

TEST_CASE("a host may send every request it is allowed before it reads an answer") {
  Host::unplug();
  DapInterface interface;
  REQUIRE(interface.opened(512));
  CHECK_FALSE(interface.request().has_value());

  constexpr std::uint8_t kAllowed = debug::Dap::kPacketCount;
  for (std::uint8_t number = 1; number <= kAllowed; ++number) {
    CHECK(Host::send(interface, std::vector<std::uint8_t>(number, number)));
  }
  CHECK_FALSE(Host::send(interface, std::array<std::uint8_t, 1>{0xFF}));

  for (std::uint8_t number = 1; number <= kAllowed; ++number) {
    REQUIRE(interface.request().has_value());
    CHECK(interface.request()->size() == number);
    Probe::answer(interface, 4);
    // The next request waits until this answer has left its buffer.
    CHECK_FALSE(interface.request().has_value());
    CHECK(Host::receive(interface) == std::vector<std::uint8_t>(4, number));
  }
  CHECK_FALSE(interface.request().has_value());
  CHECK(Host::send(interface, std::array<std::uint8_t, 1>{7}));
}

TEST_CASE("a request without an answer makes way for the next") {
  Host::unplug();
  DapInterface interface;
  REQUIRE(interface.opened(512));
  Host::send(interface, std::array<std::uint8_t, 1>{7});
  interface.answer(0);
  CHECK_FALSE(Host::sending.has_value());
  CHECK(Host::send(interface, std::array<std::uint8_t, 1>{8}));
  CHECK(interface.request().has_value());
}

TEST_CASE("requests and answers are single packets of the bus at either speed") {
  for (const std::uint16_t packet_size : {std::uint16_t{64}, std::uint16_t{512}}) {
    CAPTURE(packet_size);
    Host::unplug();
    DapInterface interface;
    REQUIRE(interface.opened(packet_size));
    // With more room than this, a request that fills its packet would not end the transfer.
    CHECK(Host::listening->size() == packet_size);
    CHECK(interface.answer_buffer().size() == packet_size);

    Host::send(interface, std::vector<std::uint8_t>(packet_size, 1));
    REQUIRE(interface.request().has_value());
    CHECK(interface.request()->size() == packet_size);
    Probe::answer(interface, packet_size);
    CHECK(Host::receive(interface)->size() == packet_size);
    CHECK_FALSE(Host::receive(interface).has_value());
  }
}

TEST_CASE("a bus reset forgets everything, and the next host starts afresh") {
  Host::unplug();
  DapInterface interface;
  REQUIRE(interface.opened(512));
  Host::send(interface, std::array<std::uint8_t, 1>{1});
  Host::send(interface, std::array<std::uint8_t, 1>{2});
  Probe::answer(interface, 4);

  Host::unplug();
  interface.reset();
  CHECK_FALSE(interface.request().has_value());
  REQUIRE(interface.opened(64));
  CHECK(Host::send(interface, std::array<std::uint8_t, 1>{3}));
  Probe::answer(interface, 1);
  CHECK(Host::receive(interface) == std::vector<std::uint8_t>{3});
}
