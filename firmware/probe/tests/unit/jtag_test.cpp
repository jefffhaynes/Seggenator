#include "debug/jtag.hpp"

#include <array>
#include <cstdint>
#include <span>
#include <string>
#include <vector>

#include "debug/jtag_chain.hpp"
#include "simulator/running_probe.hpp"
#include "simulator/scripted_chain.hpp"
#include "simulator/tap_chain.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using debug::Ack;
using debug::Jtag;
using debug::JtagChain;
using debug::PinSet;
using debug::Request;
using simulator::DebugPortTap;
using simulator::PlainTap;
using simulator::RunningProbe;
using simulator::ScriptedChain;
using simulator::TapChain;

namespace {

/// Every way the engine clocks bits: SPI2 at its fastest and slowest, and bit-banging.
constexpr std::array kClocks{18'000'000U, 9'000'000U, 562'500U, 140'625U, 100'000U, 1'000U};

constexpr Request kReadControl{0x06};
constexpr Request kReadSelect{0x0A};
constexpr Request kWriteSelect{0x08};
constexpr Request kReadBuffer = Request::read_buffer();
constexpr Request kWriteAddress{0x05};
constexpr Request kWriteData{0x0D};
constexpr Request kReadData{0x0F};

/// An Arm debug port between two devices with longer instruction registers, on a probe.
class Bench {
 public:
  static constexpr std::array<std::uint8_t, 3> kLengths{5, 4, 38};
  static constexpr std::size_t kArm = 1;

  Bench() { REQUIRE(description.configure(kLengths)); }

  PlainTap near{5, 0x1234'5677};
  DebugPortTap arm;
  PlainTap far{38, std::nullopt};
  TapChain chain{near, arm, far};
  RunningProbe probe{&chain};
  JtagChain description;
};

class Bits {
 public:
  /// The first `count` bits of `bytes`, lowest first.
  static std::string of(std::span<const std::uint8_t> bytes, std::size_t count) {
    std::string bits;
    for (std::size_t bit = 0; bit < count; ++bit) {
      bits += ((bytes[bit / 8] >> (bit % 8)) & 1) != 0 ? '1' : '0';
    }
    return bits;
  }
};

/// To Run-Test/Idle from anywhere.
constexpr std::array<std::uint8_t, 1> kReset{0b01'1111};
constexpr std::size_t kResetBits = 6;

}  // namespace

TEST_CASE("a chain knows what lies on both sides of the selected device") {
  JtagChain chain;
  CHECK(chain.instruction_length() == 4);
  CHECK(chain.devices_before() + chain.devices_after() == 0);
  CHECK(chain.instruction_bits_before() + chain.instruction_bits_after() == 0);
  CHECK_FALSE(chain.select(1));

  REQUIRE(chain.configure(std::array<std::uint8_t, 4>{5, 4, 6, 8}));
  REQUIRE(chain.select(2));
  CHECK(chain.instruction_length() == 6);
  CHECK(chain.devices_before() == 2);
  CHECK(chain.devices_after() == 1);
  CHECK(chain.instruction_bits_before() == 9);
  CHECK(chain.instruction_bits_after() == 8);
}

TEST_CASE("an impossible chain is refused and changes nothing") {
  JtagChain chain;
  REQUIRE(chain.configure(std::array<std::uint8_t, 2>{5, 6}));
  REQUIRE(chain.select(1));
  CHECK_FALSE(chain.configure({}));
  CHECK_FALSE(chain.configure(std::array<std::uint8_t, 9>{4, 4, 4, 4, 4, 4, 4, 4, 4}));
  CHECK_FALSE(chain.configure(std::array<std::uint8_t, 2>{4, 0}));
  CHECK_FALSE(chain.configure(std::array<std::uint8_t, 1>{65}));
  CHECK_FALSE(chain.select(2));
  CHECK(chain.instruction_length() == 6);
  CHECK(chain.devices_before() == 1);
}

TEST_CASE("bits go out and come in unchanged at every clock and length") {
  constexpr std::array<std::uint8_t, 8> kOut{0xA5, 0x0F, 0x3C, 0x81, 0x7E, 0x55, 0xC3, 0x12};
  constexpr std::array<std::uint8_t, 8> kIn{0x36, 0xE1, 0x5A, 0x9B, 0x04, 0xFF, 0x28, 0xD7};
  for (const std::uint32_t hz : kClocks) {
    for (const std::size_t count : {1U, 7U, 8U, 9U, 31U, 32U, 33U, 47U, 64U}) {
      for (const bool mode_select : {false, true}) {
        CAPTURE(hz);
        CAPTURE(count);
        CAPTURE(mode_select);
        ScriptedChain target{Bits::of(kIn, count)};
        const RunningProbe probe{&target};
        Jtag jtag{JtagChain{}, 0, hz};
        std::vector<std::uint8_t> received((count + 7) / 8);
        CHECK(jtag.exchange(mode_select, kOut, received, count));
        CHECK(target.data() == Bits::of(kOut, count));
        CHECK(target.mode_select() == std::string(count, mode_select ? '1' : '0'));
        CHECK(Bits::of(received, count) == Bits::of(kIn, count));
      }
    }
  }
}

TEST_CASE("sequences go out on TMS with TDI high") {
  ScriptedChain target;
  const RunningProbe probe{&target};
  Jtag jtag{JtagChain{}, 0, 4'000'000};
  constexpr std::array<std::uint8_t, 2> kLevels{0x9E, 0xE7};
  jtag.send(kLevels, 11);
  CHECK(target.mode_select() == "01111001111");
  CHECK(target.data() == std::string(11, '1'));
}

TEST_CASE("an access reaches its device in the middle of a chain at every clock") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    Bench bench;
    Jtag jtag{bench.description, 0, hz};
    jtag.send(kReset, kResetBits);
    REQUIRE(jtag.select(Bench::kArm));

    CHECK(jtag.access(kWriteSelect, 0xDEAD'BEEF).ack == Ack::Ok);
    CHECK(bench.arm.select == 0xDEAD'BEEF);
    CHECK(jtag.access(kReadSelect, 0).ack == Ack::Ok);
    const auto answer = jtag.access(kReadBuffer, 0);
    CHECK(answer.ack == Ack::Ok);
    CHECK(answer.value == 0xDEAD'BEEF);

    CHECK(jtag.access(kWriteAddress, 0x2000'0000).ack == Ack::Ok);
    CHECK(jtag.access(kWriteData, 0x0123'4567).ack == Ack::Ok);
    CHECK(bench.arm.memory.at(0x2000'0000) == 0x0123'4567);

    CHECK(bench.chain.idle());
    CHECK(bench.chain.instruction(0) == bench.near.bypass());
    CHECK(bench.chain.instruction(2) == bench.far.bypass());
  }
}

TEST_CASE("a debug port with an 8-bit instruction register understands the instructions") {
  DebugPortTap arm{8};
  TapChain chain{arm};
  const RunningProbe probe{&chain};
  JtagChain description;
  REQUIRE(description.configure(std::array<std::uint8_t, 1>{8}));
  Jtag jtag{description, 0, 9'000'000};
  jtag.send(kReset, kResetBits);
  REQUIRE(jtag.select(0));
  CHECK(jtag.access(kWriteSelect, 0xDEAD'BEEF).ack == Ack::Ok);
  CHECK(arm.select == 0xDEAD'BEEF);
  CHECK(jtag.access(kWriteAddress, 0x2000'0000).ack == Ack::Ok);
  CHECK(jtag.access(kWriteData, 0x0123'4567).ack == Ack::Ok);
  CHECK(arm.memory.at(0x2000'0000) == 0x0123'4567);
  CHECK(jtag.access(Request::write_abort(), 0x1F).ack == Ack::Ok);
  CHECK(arm.aborts == std::vector<std::uint32_t>{0x1F});
}

TEST_CASE("a TCK that was set low by hand gives no clock of its own") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedChain target;
    const RunningProbe probe{&target};
    Jtag jtag{JtagChain{}, 0, hz};
    constexpr std::array<std::uint8_t, 2> kBytes{0x9E, 0xE7};
    Jtag::set_pins(PinSet{0}, PinSet{PinSet::kClock});
    CHECK(jtag.exchange(false, kBytes, {}, 16));
    CHECK(target.data() == "0111100111100111");
  }
}

TEST_CASE("one read gives the value of the read before it") {
  Bench bench;
  bench.arm.memory = {{0, 11}, {4, 22}, {8, 33}};
  Jtag jtag{bench.description, 0, 9'000'000};
  jtag.send(kReset, kResetBits);
  REQUIRE(jtag.select(Bench::kArm));
  CHECK(jtag.access(kWriteAddress, 0).ack == Ack::Ok);
  CHECK(jtag.access(kReadData, 0).ack == Ack::Ok);
  CHECK(jtag.access(kReadData, 0).value == 11);
  CHECK(jtag.access(kReadData, 0).value == 22);
  CHECK(jtag.access(kReadBuffer, 0).value == 33);
}

TEST_CASE("an instruction is loaded once for a run of accesses, and again in the next batch") {
  Bench bench;
  Jtag jtag{bench.description, 0, 9'000'000};
  jtag.send(kReset, kResetBits);
  REQUIRE(jtag.select(Bench::kArm));
  for (int access = 0; access < 3; ++access) {
    CHECK(jtag.access(kReadControl, 0).ack == Ack::Ok);
  }
  CHECK(bench.chain.instruction_scans() == 1);
  CHECK(jtag.access(kReadData, 0).ack == Ack::Ok);
  CHECK(bench.chain.instruction_scans() == 2);

  // A target that resets itself between two batches has forgotten its instruction.
  bench.chain.reset();
  REQUIRE(jtag.select(Bench::kArm));
  CHECK(jtag.access(kReadData, 0).ack == Ack::Ok);
  CHECK(bench.chain.instruction_scans() == 3);
}

TEST_CASE("a debug port that is busy answers WAIT and drops the access") {
  Bench bench;
  Jtag jtag{bench.description, 0, 9'000'000};
  jtag.send(kReset, kResetBits);
  REQUIRE(jtag.select(Bench::kArm));
  bench.arm.wait_for(1);
  CHECK(jtag.access(kWriteSelect, 0x10).ack == Ack::Wait);
  CHECK(bench.arm.select == 0);
  CHECK(jtag.access(kWriteSelect, 0x10).ack == Ack::Ok);
  CHECK(bench.arm.select == 0x10);
}

TEST_CASE("ABORT has an instruction of its own and goes through while the port is busy") {
  Bench bench;
  Jtag jtag{bench.description, 0, 9'000'000};
  jtag.send(kReset, kResetBits);
  REQUIRE(jtag.select(Bench::kArm));
  bench.arm.wait_for(1'000);
  CHECK(jtag.access(Request::write_abort(), 0x1F).ack == Ack::Ok);
  CHECK(bench.arm.aborts == std::vector<std::uint32_t>{0x1F});
}

TEST_CASE("nobody on the chain is NoResponse, whichever way TDO is stuck") {
  for (const char level : {'0', '1'}) {
    CAPTURE(level);
    ScriptedChain target{std::string(200, level)};
    const RunningProbe probe{&target};
    Jtag jtag{JtagChain{}, 0, 9'000'000};
    CHECK(jtag.access(kReadControl, 0).ack == Ack::NoResponse);
  }
}

TEST_CASE("idle cycles follow each access") {
  const Bench bench;
  Jtag jtag{bench.description, 0, 9'000'000};
  jtag.send(kReset, kResetBits);
  REQUIRE(jtag.select(Bench::kArm));
  CHECK(jtag.access(kReadControl, 0).ack == Ack::Ok);
  const unsigned before = bench.chain.idle_clocks();
  CHECK(jtag.access(kReadControl, 0).ack == Ack::Ok);
  const unsigned without = bench.chain.idle_clocks() - before;
  jtag.set_idle_cycles(20);
  CHECK(jtag.access(kReadControl, 0).ack == Ack::Ok);
  CHECK(bench.chain.idle_clocks() - before - without == without + 20);
}

TEST_CASE("every device's IDCODE is found, behind devices with and without one") {
  PlainTap first{5, 0x1234'5677};
  PlainTap second{8, std::nullopt};
  DebugPortTap third;
  PlainTap fourth{6, std::nullopt};
  TapChain chain{first, second, third, fourth};
  const RunningProbe probe{&chain};
  JtagChain description;
  REQUIRE(description.configure(std::array<std::uint8_t, 4>{5, 8, 4, 6}));
  Jtag jtag{description, 0, 9'000'000};
  CHECK(jtag.read_idcode() == 0x1234'5677);
  REQUIRE(jtag.select(1));
  CHECK((jtag.read_idcode().value() & 1) == 0);
  REQUIRE(jtag.select(2));
  CHECK(jtag.read_idcode() == DebugPortTap::kIdcodeValue);
  REQUIRE(jtag.select(3));
  CHECK((jtag.read_idcode().value() & 1) == 0);
  CHECK(chain.idle());
}

TEST_CASE("the JTAG clock is the fastest that is not above the one asked for") {
  const RunningProbe probe;
  Jtag jtag{JtagChain{}, 0, 1'000'000};
  CHECK(jtag.set_clock(100'000'000) == 18'000'000);
  CHECK(jtag.set_clock(17'999'999) == 9'000'000);
  CHECK(jtag.set_clock(140'625) == 140'625);
  CHECK(jtag.set_clock(140'624) == 140'624);
  CHECK(jtag.set_clock(0) == 1'000);
}

TEST_CASE("the JTAG clock on the wire is no faster than it says") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedChain target;
    const RunningProbe probe{&target};
    Jtag jtag{JtagChain{}, 0, hz};
    constexpr std::array<std::uint8_t, 16> kBytes{};
    const auto start = probe.model.now();
    CHECK(jtag.exchange(false, kBytes, {}, 128));
    CHECK(probe.model.now() - start >= 128 * std::uint64_t{chip::ClockTree::kHclkHz} / hz);
  }
}

TEST_CASE("an answer that takes long is in time at every clock") {
  // More than half a clock at 18 MHz, and nearly as long as there is at 9 MHz.
  constexpr std::chrono::nanoseconds kLongRoundTrip{45};
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    Bench bench;
    bench.probe.model.set_round_trip(kLongRoundTrip);
    Jtag jtag{bench.description, 0, hz};
    jtag.send(kReset, kResetBits);
    REQUIRE(jtag.select(Bench::kArm));
    CHECK(jtag.access(kWriteSelect, 0xCAFE'F00D).ack == Ack::Ok);
    CHECK(jtag.access(kReadSelect, 0).ack == Ack::Ok);
    CHECK(jtag.access(kReadBuffer, 0).value == 0xCAFE'F00D);
  }
}

TEST_CASE("an SPI that stops answering costs one JTAG access and not the probe") {
  Bench bench;
  Jtag jtag{bench.description, 0, 4'000'000};
  bench.probe.model.break_spi(simulator::SpiModel::Cure::None);
  CHECK(jtag.access(kReadControl, 0).ack == Ack::NoResponse);
  CHECK_FALSE(jtag.read_idcode().has_value());
  constexpr std::uint64_t kMillisecond = chip::ClockTree::kHclkHz / 1'000;
  CHECK(bench.probe.model.longest_masked() < 2 * kMillisecond);
}

TEST_CASE("a JTAG access works again once a reset has put the SPI right") {
  Bench bench;
  Jtag jtag{bench.description, 0, 4'000'000};
  bench.probe.model.break_spi(simulator::SpiModel::Cure::Reset);
  CHECK(jtag.access(kWriteSelect, 1).ack == Ack::NoResponse);
  jtag.send(kReset, kResetBits);
  CHECK(jtag.select(Bench::kArm));
  CHECK(jtag.access(kWriteSelect, 2).ack == Ack::Ok);
  CHECK(bench.arm.select == 2);
}

TEST_CASE("the longest chain at the slowest clock keeps the watchdog fed") {
  ScriptedChain target;
  const RunningProbe probe{&target};
  JtagChain chain;
  REQUIRE(chain.configure(std::array<std::uint8_t, 8>{64, 64, 64, 64, 64, 64, 64, 64}));
  REQUIRE(chain.select(4));
  Jtag jtag{chain, 255, 1'000};
  chip::Watchdog::feed();
  static_cast<void>(jtag.access(kReadControl, 0));
  chip::Watchdog::feed();
  static_cast<void>(jtag.read_idcode());
  constexpr std::uint64_t kSecond = chip::ClockTree::kHclkHz;
  CHECK(probe.model.longest_unfed() < kSecond);
}

TEST_CASE("a JTAG session lets go of the target when it ends") {
  const RunningProbe probe;
  {
    const Jtag jtag{JtagChain{}, 0, 4'000'000};
    CHECK(probe.model.drives_target());
    CHECK(probe.model.spi_enabled());
  }
  CHECK_FALSE(probe.model.drives_target());
  CHECK_FALSE(probe.model.spi_enabled());
  CHECK(probe.model.target_clocks() == 0);
}
