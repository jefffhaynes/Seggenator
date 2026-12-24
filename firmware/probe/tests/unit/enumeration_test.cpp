/// What a computer reads from the probe before any program uses it. The expected bytes are written
/// out here and not taken from the firmware, so that a slip in either shows.

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <vector>

#include "chip/backup_memory.hpp"
#include "core/byte_io.hpp"
#include "simulator/failure.hpp"
#include "unit/application_bench.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using core::ByteReader;

namespace {

using Bench = ApplicationBench;
using Bytes = Bench::Bytes;

constexpr std::uint8_t kFromDevice = 0x80;
constexpr std::uint8_t kGetDescriptor = 6;
constexpr std::uint16_t kEnglish = 0x0409;

const Bytes kDevice{
    18,   0x01,        // Device descriptor.
    0x10, 0x02,        // USB 2.1.
    0xEF, 0x02, 0x01,  // Made of functions that interface associations describe.
    64,                // Control packets.
    0x09, 0x12,        // Vendor 0x1209.
    0x01, 0x00,        // Product 0x0001.
    0x00, 0x01,        // Release.
    1,    2,    3,     // Manufacturer, product and serial number.
    1,                 // Configurations.
};

/// At high speed.
const Bytes kConfiguration{
    9,    0x02, 146,  0,    5,    1,    0,    0x80,
    250,  // 146 bytes, 5 interfaces, bus-powered, 500 mA.

    9,    0x04, 0,    0,    3,    0xFF, 0x00, 0x00,
    4,                                      // Interface 0: CMSIS-DAP.
    7,    0x05, 0x01, 2,    0x00, 0x02, 0,  // Bulk, 512 bytes.
    7,    0x05, 0x81, 2,    0x00, 0x02, 0,  //
    7,    0x05, 0x82, 2,    0x00, 0x02, 0,  //

    9,    0x04, 1,    0,    2,    0xFF, 0x00, 0x00,
    5,                                      // Interface 1: dseg's own protocol.
    7,    0x05, 0x03, 2,    0x00, 0x02, 0,  //
    7,    0x05, 0x83, 2,    0x00, 0x02, 0,  //

    8,    0x0B, 2,    2,    0x02, 0x02, 0x00, 6,  // Interfaces 2 and 3 are one function.
    9,    0x04, 2,    0,    1,    0x02, 0x02, 0x00,
    6,                                       // Interface 2: a serial port, abstract control model.
    5,    0x24, 0x00, 0x20, 0x01,            // CDC 1.2.
    5,    0x24, 0x01, 0x00, 3,               // No call management. The data is on interface 3.
    4,    0x24, 0x02, 0x02,                  // It has a rate and a format.
    5,    0x24, 0x06, 2,    3,               // Interface 2 controls interface 3.
    7,    0x05, 0x85, 3,    8,    0,    16,  // Interrupt, 8 bytes.
    9,    0x04, 3,    0,    2,    0x0A, 0x00, 0x00,
    6,                                      // Interface 3: its data.
    7,    0x05, 0x04, 2,    0x00, 0x02, 0,  //
    7,    0x05, 0x84, 2,    0x00, 0x02, 0,  //

    9,    0x04, 4,    0,    0,    0xFE, 0x01, 0x01,
    7,                                      // Interface 4: DFU, while the application runs.
    9,    0x21, 0x09, 0xE8, 0x03, 64,   0,  // Downloads, detaches by itself within 1,000 ms.
    0x10, 0x01,                             // DFU 1.1.
};

/// What programs on the computer do with a device that they have just found.
class Reader {
 public:
  explicit Reader(Bench& bench) : bench_{bench} {}

  Bytes descriptor(std::uint8_t type, std::uint8_t index = 0, std::uint16_t language = 0) {
    constexpr std::uint16_t kPlenty = 1'024;
    const auto answer = bench_.control({.type = kFromDevice,
                                        .request = kGetDescriptor,
                                        .value = static_cast<std::uint16_t>((type << 8) | index),
                                        .index = language,
                                        .length = kPlenty});
    REQUIRE(answer.accepted);
    return answer.data;
  }

  std::string string(std::uint8_t index) {
    constexpr std::uint8_t kType = 3;
    const Bytes bytes = descriptor(kType, index, kEnglish);
    ByteReader reader{bytes};
    CHECK(reader.u8() == bytes.size());
    CHECK(reader.u8() == kType);
    return text(reader, bytes.size() - 2);
  }

  /// `bytes` bytes of UTF-16, which hold nothing but ASCII.
  static std::string text(ByteReader& reader, std::size_t bytes) {
    std::string text;
    for (std::size_t unit = 0; unit < bytes / 2; ++unit) {
      text.push_back(static_cast<char>(reader.u16()));
    }
    return text;
  }

 private:
  Bench& bench_;
};

/// Windows as it looks for a driver: it reads Microsoft's own descriptors, which say what no class
/// of USB devices does.
class Windows {
 public:
  /// What it finds out about an interface.
  struct Function {
    std::uint8_t interface = 0;
    /// The driver that it asks for, and what the driver should note in the registry.
    std::string driver;
    std::string property;
    std::string value;

    bool operator==(const Function&) const = default;
  };

  explicit Windows(Bench& bench) : bench_{bench} {}

  std::vector<Function> read_functions() {
    const Bytes set = read_set();
    ByteReader reader{set};
    check_header(reader, 10, 0);
    CHECK(reader.u32() == kVersion);
    CHECK(reader.u16() == set.size());
    check_header(reader, 8, 1);
    CHECK(reader.u16() == 0);
    CHECK(reader.u16() == set.size() - 10);

    std::vector<Function> functions;
    while (reader.remaining() > 0) {
      functions.push_back(read_function(reader));
    }
    CHECK(reader.ok());
    return functions;
  }

 private:
  /// Windows 8.1, the first version that asks.
  static constexpr std::uint32_t kVersion = 0x0603'0000;

  Bytes read_set() {
    constexpr std::uint8_t kObjectStore = 15;
    const Bytes store = Reader{bench_}.descriptor(kObjectStore);
    // One capability, with Microsoft's own number, {D8DD60DF-4589-4CC7-9CD2-659D9E648A9F}.
    const Bytes expected{5,    0x0F, 33,   0,    1,     //
                         28,   0x10, 0x05, 0,           //
                         0xDF, 0x60, 0xDD, 0xD8, 0x89,  //
                         0x45, 0xC7, 0x4C, 0x9C, 0xD2,  //
                         0x65, 0x9D, 0x9E, 0x64, 0x8A, 0x9F};
    REQUIRE(store.size() == 33);
    CHECK(Bytes(store.begin(), store.begin() + 25) == expected);
    ByteReader rest{std::span{store}.last(8)};
    CHECK(rest.u32() == kVersion);
    const std::uint16_t length = rest.u16();
    const std::uint8_t request = rest.u8();
    CHECK(rest.u8() == 0);

    constexpr std::uint8_t kVendorFromDevice = 0xC0;
    constexpr std::uint16_t kDescriptorIndex = 7;
    const auto answer = bench_.control({.type = kVendorFromDevice,
                                        .request = request,
                                        .value = 0,
                                        .index = kDescriptorIndex,
                                        .length = length});
    REQUIRE(answer.accepted);
    CHECK(answer.data.size() == length);
    return answer.data;
  }

  static void check_header(ByteReader& reader, std::uint16_t length, std::uint16_t type) {
    CHECK(reader.u16() == length);
    CHECK(reader.u16() == type);
  }

  static Function read_function(ByteReader& reader) {
    Function function;
    check_header(reader, 8, 2);
    function.interface = reader.u8();
    CHECK(reader.u8() == 0);
    const std::size_t before = reader.remaining();
    const std::uint16_t length = reader.u16();

    check_header(reader, 20, 3);
    for (const std::uint8_t letter : reader.bytes(8)) {
      if (letter != 0) {
        function.driver.push_back(static_cast<char>(letter));
      }
    }
    CHECK(reader.u32() == 0);
    CHECK(reader.u32() == 0);

    const std::size_t property = reader.remaining();
    const std::uint16_t property_length = reader.u16();
    CHECK(reader.u16() == 4);
    CHECK(reader.u16() == 7);  // A list of strings.
    function.property = terminated(reader, reader.u16(), 1);
    function.value = terminated(reader, reader.u16(), 2);
    CHECK(property - reader.remaining() == property_length);
    // The header's first six bytes came before `before`.
    CHECK(before - reader.remaining() + 6 == length);
    return function;
  }

  /// Text of `bytes` bytes, with as many zeros at its end as the format asks for.
  static std::string terminated(ByteReader& reader, std::size_t bytes, std::size_t zeros) {
    std::string text = Reader::text(reader, bytes);
    REQUIRE(text.size() > zeros);
    CHECK(text.substr(text.size() - zeros) == std::string(zeros, '\0'));
    text.resize(text.size() - zeros);
    return text;
  }

  Bench& bench_;
};

}  // namespace

TEST_CASE("a computer reads what the probe is") {
  Bench bench;
  Reader reader{bench};
  constexpr std::uint8_t kDeviceType = 1;
  constexpr std::uint8_t kConfigurationType = 2;
  constexpr std::uint8_t kQualifierType = 6;
  CHECK(reader.descriptor(kDeviceType) == kDevice);
  CHECK(reader.descriptor(kConfigurationType) == kConfiguration);
  CHECK(reader.descriptor(kQualifierType) ==
        Bytes{10, 0x06, 0x10, 0x02, 0xEF, 0x02, 0x01, 64, 1, 0});
}

TEST_CASE("at full speed only the size of the packets differs") {
  Bench bench{usb::Speed::Full};
  constexpr std::uint8_t kConfigurationType = 2;
  Bytes expected = kConfiguration;
  for (std::size_t at = 0; at < expected.size(); at += expected[at]) {
    constexpr std::uint8_t kEndpointType = 5;
    constexpr std::uint8_t kBulk = 2;
    if (expected[at + 1] == kEndpointType && expected[at + 3] == kBulk) {
      expected[at + 4] = 64;
      expected[at + 5] = 0;
    }
  }
  CHECK(Reader{bench}.descriptor(kConfigurationType) == expected);
}

TEST_CASE("a computer may ask what the probe would be at the other speed") {
  constexpr std::uint8_t kConfigurationType = 2;
  constexpr std::uint8_t kOtherSpeedType = 7;
  const auto read = [](usb::Speed speed, std::uint8_t type) {
    Bench bench{speed};
    return Reader{bench}.descriptor(type);
  };
  for (const usb::Speed speed : {usb::Speed::High, usb::Speed::Full}) {
    const usb::Speed other = speed == usb::Speed::High ? usb::Speed::Full : usb::Speed::High;
    Bytes expected = read(other, kConfigurationType);
    expected[1] = kOtherSpeedType;
    CHECK(read(speed, kOtherSpeedType) == expected);
  }
}

TEST_CASE("a computer that wants another configuration than the only one is refused") {
  Bench bench;
  constexpr std::uint8_t kToDevice = 0x00;
  constexpr std::uint8_t kSetConfiguration = 9;
  bench.probe.model.expect_library_refusal();
  CHECK_FALSE(bench
                  .control({.type = kFromDevice,
                            .request = kGetDescriptor,
                            .value = 0x0201,
                            .index = 0,
                            .length = 9})
                  .accepted);
  CHECK_FALSE(bench
                  .control({.type = kToDevice,
                            .request = kSetConfiguration,
                            .value = 5,
                            .index = 0,
                            .length = 0})
                  .accepted);
  bench.host.reset();
  bench.run_until([&] { return !bench.host.configured(); });
  bench.run_until([&] { return bench.host.configured(); });
  CHECK(bench.dap({0x03}) == Bytes{0x03, 0x00});
}

TEST_CASE("the names that programs look for") {
  Bench bench;
  Reader reader{bench};
  CHECK(reader.descriptor(3, 0) == Bytes{4, 0x03, 0x09, 0x04});
  CHECK(reader.string(1) == "dseg");
  // Debuggers take a probe for a CMSIS-DAP one by these two.
  CHECK(reader.string(2) == "probe-hs CMSIS-DAP");
  CHECK(reader.string(4) == "CMSIS-DAP v2 Interface");
  // The simulated chip's unique ID.
  CHECK(reader.string(3) == "012345671234567823456789");
  CHECK(reader.string(5) == "probe-hs native");
  CHECK(reader.string(6) == "probe-hs serial port");
  CHECK(reader.string(7) == "probe-hs DFU");
  const auto beyond = bench.control({.type = kFromDevice,
                                     .request = kGetDescriptor,
                                     .value = 0x0308,
                                     .index = kEnglish,
                                     .length = 255});
  CHECK_FALSE(beyond.accepted);
}

TEST_CASE("Windows finds a driver for every function without being given one") {
  Bench bench;
  const std::string kDriver = "WINUSB";
  const std::string kProperty = "DeviceInterfaceGUIDs";
  using Function = Windows::Function;
  // The first is the one that all CMSIS-DAP probes share. Windows knows serial ports by itself.
  CHECK(Windows{bench}.read_functions() ==
        std::vector<Function>{
            {0, kDriver, kProperty, "{CDB3B5AD-293B-4663-AA36-1AAE46463776}"},
            {1, kDriver, kProperty, "{08A3586E-F67E-4DD1-9BC9-AB93C4D19E3B}"},
            {4, kDriver, kProperty, "{DDD52C07-B783-4D0B-A932-54C201E8D48B}"},
        });
}

TEST_CASE("dfu-util sends the probe into its bootloader") {
  Bench bench;
  constexpr std::uint8_t kClassToInterface = 0x21;
  constexpr std::uint8_t kDetach = 0;
  constexpr std::uint16_t kDfuInterface = 4;
  std::optional<bool> accepted;
  bench.host.control({.type = kClassToInterface,
                      .request = kDetach,
                      .value = 1'000,
                      .index = kDfuInterface,
                      .length = 0},
                     {}, [&](const auto& answer) { accepted = answer.accepted; });
  CHECK_THROWS_AS(bench.run(100ms), simulator::ChipReset);
  // It has to be told first that this went well.
  CHECK(accepted == true);
  CHECK(chip::BackupMemory{}.read(chip::BackupMemory::Slot::BootRequest) == 0xB007'DF00);
}

TEST_CASE("the serial port keeps the format that it was given, unless it can't do it") {
  Bench bench;
  constexpr std::uint8_t kClassToInterface = 0x21;
  constexpr std::uint8_t kClassFromInterface = 0xA1;
  constexpr std::uint8_t kSetLineCoding = 0x20;
  constexpr std::uint8_t kGetLineCoding = 0x21;
  constexpr std::uint8_t kSetControlLines = 0x22;
  constexpr std::uint16_t kSerialInterface = 2;
  const auto set = [&](const Bytes& coding) {
    return bench
        .control({.type = kClassToInterface,
                  .request = kSetLineCoding,
                  .value = 0,
                  .index = kSerialInterface,
                  .length = static_cast<std::uint16_t>(coding.size())},
                 coding)
        .accepted;
  };
  const auto get = [&] {
    return bench.control({.type = kClassFromInterface,
                          .request = kGetLineCoding,
                          .value = 0,
                          .index = kSerialInterface,
                          .length = 7});
  };
  // 115,200 bit/s, one stop bit, no parity, 8 data bits.
  CHECK(get().data == Bytes{0x00, 0xC2, 0x01, 0x00, 0, 0, 8});

  const std::vector<Bytes> possible{
      {0x00, 0x10, 0x0E, 0x00, 0, 0, 8},  // 921,600 bit/s
      {0x26, 0x02, 0x00, 0x00, 0, 1, 8},  // 550 bit/s and odd parity
      {0x10, 0x55, 0x22, 0x00, 2, 2, 8},  // 2.25 Mbit/s, even parity and two stop bits
  };
  for (const Bytes& coding : possible) {
    CAPTURE(coding);
    CHECK(set(coding));
    CHECK(get().data == coding);
  }
  const std::vector<Bytes> impossible{
      {0x00, 0x00, 0x00, 0x00, 0, 0, 8},  // no rate
      {0x25, 0x02, 0x00, 0x00, 0, 0, 8},  // 549 bit/s
      {0x11, 0x55, 0x22, 0x00, 0, 0, 8},  // just over 2.25 Mbit/s
      {0x00, 0xC2, 0x01, 0x00, 1, 0, 8},  // one and a half stop bits
      {0x00, 0xC2, 0x01, 0x00, 0, 3, 8},  // a parity bit that is always 1
      {0x00, 0xC2, 0x01, 0x00, 0, 0, 7}, {0x00, 0xC2, 0x01, 0x00, 0, 0, 16},
      {0x00, 0xC2, 0x01, 0x00, 0, 0},
  };
  for (const Bytes& coding : impossible) {
    CAPTURE(coding);
    CHECK_FALSE(set(coding));
    CHECK(get().data == possible.back());
  }
  // Terminals raise DTR and RTS, which the cable does not have, and give up if that fails.
  CHECK(bench
            .control({.type = kClassToInterface,
                      .request = kSetControlLines,
                      .value = 3,
                      .index = kSerialInterface,
                      .length = 0})
            .accepted);
}
