#include "usb/descriptors.hpp"

#include <algorithm>
#include <array>
#include <cstdint>
#include <span>
#include <utility>
#include <vector>

#include "core/byte_io.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using core::ByteReader;
using usb::Descriptors;
using usb::Interface;
using usb::Speed;

namespace {

using View = std::span<const std::uint8_t>;

class Host {
 public:
  /// Splits a configuration into its descriptors by their length bytes.
  static std::vector<View> split(View configuration) {
    std::vector<View> parts;
    while (!configuration.empty()) {
      const std::size_t length = configuration[0];
      REQUIRE(length >= 2);
      REQUIRE(length <= configuration.size());
      parts.push_back(configuration.first(length));
      configuration = configuration.subspan(length);
    }
    return parts;
  }

  static unsigned u16(View descriptor, std::size_t offset) {
    return ByteReader{descriptor.subspan(offset)}.u16();
  }
};

constexpr std::uint8_t kInterfaceType = 4;
constexpr std::uint8_t kEndpointType = 5;
constexpr std::uint8_t kAssociationType = 11;
constexpr std::uint8_t kBulk = 2;

}  // namespace

TEST_CASE("the configuration holds the interfaces and endpoints it announces") {
  for (const auto& [speed, packet_size] :
       {std::pair{Speed::Full, 64U}, std::pair{Speed::High, 512U}}) {
    const View configuration = Descriptors::kDescription.configuration(speed);
    ByteReader header{configuration};
    header.u16();
    CHECK(header.u16() == configuration.size());
    const unsigned announced = header.u8();

    unsigned interfaces = 0;
    unsigned endpoints_due = 0;
    std::vector<std::uint8_t> addresses;
    for (const View part : Host::split(configuration)) {
      if (part[1] == kInterfaceType) {
        CHECK(endpoints_due == 0);
        CHECK(part[2] == interfaces);
        ++interfaces;
        endpoints_due = part[4];
      } else if (part[1] == kEndpointType) {
        REQUIRE(endpoints_due > 0);
        --endpoints_due;
        addresses.push_back(part[2]);
        const bool bulk = part[3] == kBulk;
        CHECK(Host::u16(part, 4) == (bulk ? packet_size : 8U));
      }
    }
    CHECK(interfaces == announced);
    CHECK(endpoints_due == 0);
    CHECK(addresses == std::vector<std::uint8_t>{0x01, 0x81, 0x82, 0x03, 0x83, 0x85, 0x04, 0x84});
  }
}

TEST_CASE("each function is as long as it says") {
  constexpr std::size_t kHeader = 9;
  View rest = Descriptors::kDescription.configuration(Speed::High).subspan(kHeader);
  std::vector<std::uint8_t> first_interfaces;
  while (!rest.empty()) {
    if (rest[1] == kAssociationType) {
      // What follows is one function of the two interfaces that this names.
      CHECK(rest[2] == rest[rest[0] + 2U]);
      CHECK(rest[3] == 2);
      rest = rest.subspan(rest[0]);
    }
    REQUIRE(rest[1] == kInterfaceType);
    const Interface first{rest[2]};
    first_interfaces.push_back(rest[2]);
    const std::size_t length = Descriptors::function_length(first);
    REQUIRE(length > 0);
    REQUIRE(length <= rest.size());
    rest = rest.subspan(length);
  }
  CHECK(first_interfaces == std::vector<std::uint8_t>{0, 1, 2, 4});
}

TEST_CASE("the Microsoft descriptors nest exactly") {
  ByteReader set{Descriptors::kDescription.microsoft_os};
  const std::size_t total = Descriptors::kDescription.microsoft_os.size();
  CHECK(set.u16() == 10);
  CHECK(set.u16() == 0);
  CHECK(set.u32() == 0x0603'0000);
  CHECK(set.u16() == total);

  CHECK(set.u16() == 8);
  CHECK(set.u16() == 1);
  set.u16();
  CHECK(set.u16() == total - 10);

  for (const Interface interface :
       {Interface::CmsisDap, Interface::Native, Interface::DfuRuntime}) {
    CHECK(set.u16() == 8);
    CHECK(set.u16() == 2);
    CHECK(set.u8() == std::to_underlying(interface));
    set.u8();
    std::size_t left = set.u16() - 8U;
    while (left > 0) {
      const std::uint16_t length = set.u16();
      REQUIRE(length >= 4);
      REQUIRE(length <= left);
      set.bytes(length - 2U);
      left -= length;
    }
  }
  CHECK(set.ok());
  CHECK(set.remaining() == 0);
}

TEST_CASE("the object store points at the Microsoft descriptors") {
  const View store = Descriptors::kDescription.binary_object_store;
  CHECK(store[0] == 5);
  CHECK(Host::u16(store, 2) == store.size());
  ByteReader tail{store.last(8)};
  CHECK(tail.u32() == 0x0603'0000);
  CHECK(tail.u16() == Descriptors::kDescription.microsoft_os.size());
  CHECK(tail.u8() == usb::DeviceDescription::kMicrosoftRequest);
}
