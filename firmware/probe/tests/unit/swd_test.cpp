#include "debug/swd.hpp"

#include <array>
#include <chrono>
#include <optional>
#include <string>

#include "simulator/failure.hpp"
#include "simulator/running_probe.hpp"
#include "simulator/scripted_target.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using debug::Ack;
using debug::PinSet;
using debug::Request;
using debug::Swd;
using debug::SwdOptions;
using simulator::RunningProbe;
using simulator::ScriptedTarget;

namespace {

/// Every way the engine clocks bits: SPI1 at its fastest and slowest, and bit-banging.
constexpr std::array kClocks{36'000'000U, 18'000'000U, 4'500'000U, 281'250U, 100'000U, 1'000U};

constexpr std::array<std::uint8_t, 1> kOneBit{1};

constexpr Request kReadIdcode{0x02};
constexpr Request kWriteSelect{0x08};

class Script {
 public:
  /// `value` as it goes over the wire, followed by its parity.
  static std::string word(std::uint32_t value) {
    std::string bits;
    bool parity = false;
    for (unsigned bit = 0; bit < 32; ++bit) {
      const bool one = ((value >> bit) & 1) != 0;
      bits += one ? '1' : '0';
      parity = parity != one;
    }
    return bits + (parity ? '1' : '0');
  }
};

}  // namespace

TEST_CASE("request headers") {
  CHECK(Swd::header(Request{0x02}) == 0xA5);  // Read IDCODE.
  CHECK(Swd::header(Request{0x00}) == 0x81);  // Write ABORT.
  CHECK(Swd::header(Request{0x08}) == 0xB1);  // Write SELECT.
  CHECK(Swd::header(Request{0x0F}) == 0x9F);  // Read the access port's register 0xC.
}

TEST_CASE("a write looks the same on the wire at every clock") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedTarget target{
        "........"
        "."
        "100"
        "."};
    const RunningProbe probe{&target};
    const SwdOptions options;
    Swd swd{options, hz};
    CHECK(swd.access(kWriteSelect, 0xDEAD'BEEF).ack == Ack::Ok);
    CHECK(target.seen() ==
          "10001101"
          "."
          "..."
          "." +
              Script::word(0xDEAD'BEEF));
  }
}

TEST_CASE("a read returns the target's word at every clock") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedTarget target{
        "........"
        "."
        "100" +
        Script::word(0x0BB1'1477) + "."};
    const RunningProbe probe{&target};
    const SwdOptions options;
    Swd swd{options, hz};
    const auto answer = swd.access(kReadIdcode, 0);
    CHECK(answer.ack == Ack::Ok);
    CHECK(answer.value == 0x0BB1'1477);
    CHECK(target.seen() ==
          "10100101"
          "."
          "..." +
              std::string(33, '.') + ".");
  }
}

TEST_CASE("a read with the wrong parity is refused") {
  std::string word = Script::word(0x0BB1'1477);
  word[3] = word[3] == '1' ? '0' : '1';
  ScriptedTarget target{
      "........"
      "."
      "100" +
      word + "."};
  const RunningProbe probe{&target};
  const SwdOptions options;
  Swd swd{options, 4'000'000};
  CHECK(swd.access(kReadIdcode, 0).ack == Ack::ParityError);
}

TEST_CASE("WAIT and FAULT end the transaction after a turnaround") {
  for (const auto& [bits, ack] : {std::pair{"010", Ack::Wait}, std::pair{"001", Ack::Fault}}) {
    ScriptedTarget target{std::string{"........"
                                      "."} +
                          bits};
    const RunningProbe probe{&target};
    const SwdOptions options;
    Swd swd{options, 4'000'000};
    CHECK(swd.access(kReadIdcode, 0).ack == ack);
    CHECK(target.seen() ==
          "10100101"
          "."
          "..."
          ".");
  }
}

TEST_CASE("WAIT is followed by a data phase when the options ask for it") {
  const SwdOptions options{.always_data_phase = true};
  SUBCASE("in a read, the target's") {
    ScriptedTarget target{
        "........"
        "."
        "010"};
    const RunningProbe probe{&target};
    Swd swd{options, 4'000'000};
    CHECK(swd.access(kReadIdcode, 0).ack == Ack::Wait);
    CHECK(target.seen() ==
          "10100101"
          "."
          "..." +
              std::string(33, '.') + ".");
  }
  SUBCASE("in a write, the probe's") {
    ScriptedTarget target{
        "........"
        "."
        "010"};
    const RunningProbe probe{&target};
    Swd swd{options, 4'000'000};
    CHECK(swd.access(kWriteSelect, 0xFFFF'FFFF).ack == Ack::Wait);
    CHECK(target.seen() ==
          "10001101"
          "."
          "..."
          "." +
              std::string(33, '0'));
  }
}

TEST_CASE("the turnaround and the idle cycles are the host's choice") {
  ScriptedTarget target{
      "........"
      "..."
      "100"
      "..."};
  const RunningProbe probe{&target};
  const SwdOptions options{.turnaround = 3, .idle_cycles = 5};
  Swd swd{options, 4'000'000};
  CHECK(swd.access(kWriteSelect, 0).ack == Ack::Ok);
  CHECK(target.seen() ==
        "10001101"
        "..."
        "..."
        "..." +
            std::string(33, '0') + "00000");
}

TEST_CASE("silence is NoResponse, and the line stays released for a whole data phase") {
  ScriptedTarget target;
  const RunningProbe probe{&target};
  const SwdOptions options;
  Swd swd{options, 4'000'000};
  CHECK(swd.access(kReadIdcode, 0).ack == Ack::NoResponse);
  CHECK(target.seen() ==
        "10100101"
        "."
        "..." +
            std::string(34, '.'));
}

TEST_CASE("sequences go out lowest bit first, whole bytes or not") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedTarget target;
    const RunningProbe probe{&target};
    const SwdOptions options;
    Swd swd{options, hz};
    constexpr std::array<std::uint8_t, 2> kJtagToSwd{0x9E, 0xE7};
    swd.send(kJtagToSwd, 16);
    swd.send(kJtagToSwd, 3);
    swd.send(kJtagToSwd, 11);
    CHECK(target.seen() ==
          "0111100111100111"
          "011"
          "01111001111");
  }
}

TEST_CASE("sequences come in lowest bit first") {
  // The line is high during the turnaround.
  ScriptedTarget target{
      "."
      ".0110010"
      "011"};
  const RunningProbe probe{&target};
  const SwdOptions options;
  Swd swd{options, 4'000'000};
  swd.send(kOneBit, 1);
  std::array<std::uint8_t, 2> bits{0xFF, 0xFF};
  swd.receive(bits, 11, Swd::NextDriver::Probe);
  CHECK(bits == std::array<std::uint8_t, 2>{0x4D, 0x06});
  CHECK(target.seen() == "1...........");
}

TEST_CASE("the target keeps the line from one sequence to the next") {
  ScriptedTarget target{
      "."
      ".011"
      "0110"
      "."};
  const RunningProbe probe{&target};
  const SwdOptions options;
  Swd swd{options, 4'000'000};
  swd.send(kOneBit, 1);
  std::array<std::uint8_t, 2> bits{};
  swd.receive(std::span{bits}.first(1), 4, Swd::NextDriver::Target);
  swd.receive(std::span{bits}.last(1), 4, Swd::NextDriver::Probe);
  CHECK(bits == std::array<std::uint8_t, 2>{0x0D, 0x06});
  swd.send(kOneBit, 1);
  CHECK(target.seen() == "1........1");
}

TEST_CASE("a clock that was set low by hand gives no clock of its own") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedTarget target;
    const RunningProbe probe{&target};
    const SwdOptions options;
    Swd swd{options, hz};
    constexpr std::array<std::uint8_t, 2> kBytes{0x9E, 0xE7};
    swd.set_pins(PinSet{0}, PinSet{PinSet::kClock});
    swd.send(kBytes, 16);
    CHECK(target.seen() == "0111100111100111");
  }
}

TEST_CASE("single bits wait for a slow answer, however fast the clock is") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedTarget target{
        "........"
        "."
        "010"
        "."};
    RunningProbe probe{&target};
    probe.model.set_round_trip(60ns);
    const SwdOptions options;
    Swd swd{options, hz};
    CHECK(swd.access(kReadIdcode, 0).ack == Ack::Wait);
  }
}

TEST_CASE("the clock is the fastest that is not above the one asked for") {
  const RunningProbe probe;
  const SwdOptions options;
  Swd swd{options, 1'000'000};
  CHECK(swd.set_clock(100'000'000) == 36'000'000);
  CHECK(swd.set_clock(35'999'999) == 18'000'000);
  CHECK(swd.set_clock(10'000'000) == 9'000'000);
  CHECK(swd.set_clock(4'000'000) == 2'250'000);
  CHECK(swd.set_clock(281'250) == 281'250);
  CHECK(swd.set_clock(281'249) == 281'249);
  CHECK(swd.set_clock(0) == 1'000);
}

TEST_CASE("the SWD clock on the wire is no faster than it says") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedTarget target;
    const RunningProbe probe{&target};
    const SwdOptions options;
    Swd swd{options, hz};
    constexpr std::array<std::uint8_t, 16> kBytes{};
    const auto start = probe.model.now();
    swd.send(kBytes, 128);
    CHECK(probe.model.now() - start >= 128 * std::uint64_t{chip::ClockTree::kHclkHz} / hz);
  }
}

TEST_CASE("data that arrives late needs the late sampling point") {
  const auto read = [](std::chrono::nanoseconds round_trip, std::optional<bool> late) {
    ScriptedTarget target{
        "........"
        "."
        "100" +
        Script::word(0x0BB1'1477) + "."};
    RunningProbe probe{&target};
    probe.model.set_round_trip(round_trip);
    const SwdOptions options;
    Swd swd{options, Swd::kSource.max_hz()};
    if (late) {
      REQUIRE(swd.set_late_sampling(*late));
    }
    const auto answer = swd.access(kReadIdcode, 0);
    return answer.ack == Ack::Ok && answer.value == 0x0BB1'1477;
  };
  // 27.8 ns lie between two edges at 36 MHz, and the chip wants the data 10 ns before it samples.
  CHECK(read(17ns, false));
  CHECK_FALSE(read(19ns, false));
  CHECK_FALSE(read(9ns, true));
  CHECK(read(11ns, true));
  CHECK(read(31ns, true));
  CHECK_FALSE(read(33ns, true));
  // Which it does by itself.
  CHECK(read(31ns, std::nullopt));
}

TEST_CASE("a slow target may use up nearly the whole clock") {
  // Most bits are read by the SPI, and some one by one.
  for (const bool wait : {false, true}) {
    ScriptedTarget target{std::string("........") + "." +
                          (wait ? "010" : "100" + Script::word(0x0BB1'1477)) + "."};
    RunningProbe probe{&target};
    probe.model.set_round_trip(1'500ns);
    const SwdOptions options;
    Swd swd{options, 562'500};
    const auto answer = swd.access(kReadIdcode, 0);
    CHECK(answer.ack == (wait ? Ack::Wait : Ack::Ok));
  }
}

TEST_CASE("only the fastest clock samples late") {
  ScriptedTarget target{
      "........"
      "."
      "100" +
      Script::word(0x0BB1'1477) + "."};
  const RunningProbe probe{&target};
  const SwdOptions options;
  Swd swd{options, 18'000'000};
  CHECK_FALSE(swd.set_late_sampling(true));
  CHECK(swd.set_late_sampling(false));
  CHECK(swd.access(kReadIdcode, 0).value == 0x0BB1'1477);
}

TEST_CASE("an SPI that stops answering costs one access, not the probe") {
  ScriptedTarget target;
  RunningProbe probe{&target};
  const SwdOptions options;
  Swd swd{options, 4'000'000};
  probe.model.break_spi(simulator::SpiModel::Cure::None);
  CHECK(swd.access(kReadIdcode, 0).ack == Ack::NoResponse);
  constexpr std::uint64_t kMillisecond = chip::ClockTree::kHclkHz / 1'000;
  CHECK(probe.model.longest_masked() < 2 * kMillisecond);
}

TEST_CASE("an SPI that a reset puts right works in the next access") {
  // A dead SPI makes no clocks, so the second access is the first that the target hears of.
  ScriptedTarget target{
      "........"
      "."
      "100" +
      Script::word(0x0BB1'1477) + "."};
  RunningProbe probe{&target};
  const SwdOptions options;
  Swd swd{options, 4'000'000};
  probe.model.break_spi(simulator::SpiModel::Cure::Reset);
  CHECK(swd.access(kReadIdcode, 0).ack == Ack::NoResponse);
  REQUIRE(target.seen().empty());
  CHECK(swd.access(kReadIdcode, 0).value == 0x0BB1'1477);
}

TEST_CASE(
    "an SPI that stops within a data word fails the access, and nobody fights over the line") {
  // The header goes out, and all bytes of the word but the last few.
  for (const unsigned bytes : {1U, 2U, 3U, 4U}) {
    CAPTURE(bytes);
    const std::string answer =
        "........"
        "."
        "100";
    const SwdOptions options;
    {
      ScriptedTarget target{answer + Script::word(0) + "."};
      RunningProbe probe{&target};
      Swd swd{options, 4'000'000};
      probe.model.break_spi(simulator::SpiModel::Cure::Reset, bytes);
      CHECK(swd.access(kReadIdcode, 0).ack == Ack::NoResponse);
      CHECK_FALSE(target.driving().has_value());
    }
    {
      ScriptedTarget target{answer + "."};
      RunningProbe probe{&target};
      Swd swd{options, 4'000'000};
      probe.model.break_spi(simulator::SpiModel::Cure::Reset, bytes);
      CHECK(swd.access(kWriteSelect, 0xDEAD'BEEF).ack == Ack::NoResponse);
      // A parity bit after half a word would only confuse the target more.
      CHECK(target.seen().size() == answer.size() + 1 + (std::size_t{8} * (bytes - 1)));
    }
  }
}

TEST_CASE("interrupts are never masked for long") {
  constexpr std::uint64_t kMillisecond = chip::ClockTree::kHclkHz / 1'000;
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    ScriptedTarget target;
    const RunningProbe probe{&target};
    const SwdOptions options{.turnaround = 4, .idle_cycles = 255};
    Swd swd{options, hz};
    static_cast<void>(swd.access(kReadIdcode, 0));
    constexpr std::array<std::uint8_t, 32> kOnes{};
    swd.send(kOnes, 256);
    CHECK(probe.model.longest_masked() < 2 * kMillisecond);
  }
}

TEST_CASE("the session lets go of the target when it ends") {
  const RunningProbe probe;
  const SwdOptions options;
  {
    Swd swd{options, 4'000'000};
    CHECK(probe.model.drives_target());
    CHECK(probe.model.spi_enabled());
  }
  CHECK_FALSE(probe.model.drives_target());
  CHECK_FALSE(probe.model.spi_enabled());
  CHECK(probe.model.target_clocks() == 0);
}
