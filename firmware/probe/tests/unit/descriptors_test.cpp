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

}  // namespace

TEST_CASE("the configuration holds the interfaces and endpoints it announces") {
  for (const auto& [speed, packet_size] :
       {std::pair{Speed::Full, 64U}, std::pair{Speed::High, 512U}}) {
    const View configuration = Descriptors::configuration(speed);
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
        CHECK(Host::u16(part, 4) == packet_size);
      }
    }
    CHECK(interfaces == announced);
    CHECK(endpoints_due == 0);
    CHECK(addresses == std::vector<std::uint8_t>{0x01, 0x81, 0x82});
  }
}

TEST_CASE("the Microsoft descriptors nest exactly") {
  ByteReader set{Descriptors::microsoft_os()};
  const std::size_t total = Descriptors::microsoft_os().size();
  CHECK(set.u16() == 10);
  CHECK(set.u16() == 0);
  CHECK(set.u32() == 0x0603'0000);
  CHECK(set.u16() == total);

  CHECK(set.u16() == 8);
  CHECK(set.u16() == 1);
  set.u16();
  CHECK(set.u16() == total - 10);

  for (const std::uint8_t interface : {std::uint8_t{0}, std::uint8_t{1}}) {
    CHECK(set.u16() == 8);
    CHECK(set.u16() == 2);
    CHECK(set.u8() == interface);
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
  const View store = Descriptors::binary_object_store();
  CHECK(store[0] == 5);
  CHECK(Host::u16(store, 2) == store.size());
  ByteReader tail{store.last(8)};
  CHECK(tail.u32() == 0x0603'0000);
  CHECK(tail.u16() == Descriptors::microsoft_os().size());
  CHECK(tail.u8() == Descriptors::kMicrosoftRequest);
}
