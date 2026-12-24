#include "core/byte_io.hpp"

#include <array>
#include <cstdint>

#include <doctest/doctest.h>

using dseg::core::ByteReader;
using dseg::core::ByteWriter;

TEST_CASE("a reader takes little-endian fields in order") {
  constexpr std::array<std::uint8_t, 8> kPacket{0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08};
  ByteReader reader{kPacket};
  CHECK(reader.u8() == 0x01);
  CHECK(reader.u16() == 0x0302);
  CHECK(reader.u32() == 0x0706'0504);
  CHECK(reader.remaining() == 1);
  CHECK(reader.ok());
}

TEST_CASE("a reader that runs out returns zeros from then on, and says so") {
  constexpr std::array<std::uint8_t, 3> kPacket{0xFF, 0xFF, 0xFF};
  ByteReader reader{kPacket};
  CHECK(reader.u32() == 0);
  CHECK_FALSE(reader.ok());
  CHECK(reader.u8() == 0);
  CHECK(reader.remaining() == 0);
}

TEST_CASE("a writer appends little-endian fields") {
  std::array<std::uint8_t, 7> packet{};
  ByteWriter writer{packet};
  writer.u8(0x01);
  writer.u16(0x0302);
  writer.u32(0x0706'0504);
  CHECK(packet == std::array<std::uint8_t, 7>{0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07});
  CHECK(writer.ok());
  CHECK(writer.space() == 0);
}

TEST_CASE("a writer leaves out a field that does not fit, and says so") {
  std::array<std::uint8_t, 3> packet{};
  ByteWriter writer{packet};
  writer.u32(0xFFFF'FFFF);
  CHECK_FALSE(writer.ok());
  CHECK(writer.size() == 0);
  CHECK(packet == std::array<std::uint8_t, 3>{});
}
