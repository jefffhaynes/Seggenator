#include "board/target_supply.hpp"

#include <chrono>

#include "board/board.hpp"
#include "chip/watchdog.hpp"
#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using board::TargetSupply;
using simulator::RunningProbe;

namespace {

/// A probe with nothing but voltages on its cable.
class Bench {
 public:
  /// Lets `time` pass in a firmware that never gets round to looking at the supply.
  static void run(std::chrono::milliseconds time) { chip::CycleClock::wait(time); }

  RunningProbe probe;
  TargetSupply supply;
};

/// Within 1 %, which is better than the parts on the board.
class Near {
 public:
  static bool check(std::optional<std::uint16_t> measured, double actual) {
    return measured && *measured > (actual * 0.99) - 2 && *measured < (actual * 1.01) + 2;
  }
};

}  // namespace

TEST_CASE("the target's voltages are measured whatever the probe's own supply is") {
  Bench bench;
  CHECK(Near::check(bench.supply.millivolts(), 0));
  CHECK_FALSE(bench.supply.reset_is_high());
  for (const double millivolts : {1'200.0, 1'800.0, 3'300.0, 5'000.0}) {
    bench.probe.model.set_target_supply(millivolts);
    Bench::run(50ms);
    CHECK(Near::check(bench.supply.millivolts(), millivolts));
    CHECK(Near::check(bench.supply.reset_millivolts(), millivolts));
    CHECK(bench.supply.reset_is_high());
  }
  board::TargetReset reset;
  reset.set_asserted(true);
  Bench::run(50ms);
  CHECK(Near::check(bench.supply.reset_millivolts(), 0));
  CHECK_FALSE(bench.supply.reset_is_high());
}

TEST_CASE("the probe powers a target that has no supply") {
  Bench bench;
  CHECK_FALSE(bench.supply.is_on());
  CHECK(bench.supply.switch_on());
  CHECK(bench.supply.is_on());
  CHECK(bench.supply.switch_on());
  Bench::run(1s);
  CHECK(bench.supply.is_on());
  CHECK(Near::check(bench.supply.millivolts(), 3'300));

  bench.supply.switch_off();
  Bench::run(100ms);
  CHECK(Near::check(bench.supply.millivolts(), 0));
}

TEST_CASE("the probe leaves a target alone that has a supply") {
  for (const double millivolts : {400.0, 1'200.0, 1'800.0, 5'000.0}) {
    CAPTURE(millivolts);
    Bench bench;
    bench.probe.model.set_target_supply(millivolts);
    Bench::run(50ms);
    CHECK_FALSE(bench.supply.switch_on());
    CHECK_FALSE(bench.probe.model.drives_target());
  }
}

TEST_CASE("the limits hold for every chip whose reference is as good as the datasheet says") {
  for (const double reference : {1'170.0, 1'230.0}) {
    CAPTURE(reference);
    Bench bench;
    bench.probe.model.set_reference(reference);
    CHECK(bench.supply.switch_on());
    Bench::run(1s);
    CHECK(bench.supply.is_on());
    // A supply that would take the probe's own chip above its highest voltage, 3.6 V.
    bench.probe.model.set_target_supply(3'700);
    Bench::run(60ms);
    CHECK_FALSE(bench.supply.is_on());
  }
}

TEST_CASE("the power goes off at once when it meets a supply that has just come up") {
  Bench bench;
  // The filter in front of the converter still hides it.
  bench.probe.model.set_target_supply(5'000);
  const auto start = bench.probe.model.now();
  CHECK_FALSE(bench.supply.switch_on());
  CHECK_FALSE(bench.probe.model.drives_target());
  CHECK(bench.probe.model.now() - start < chip::ClockTree::kHclkHz / 1'000 * 10);
}

TEST_CASE("the power goes off within 11 ms, and stays off") {
  for (const double millivolts : {0.0, 5'000.0}) {
    CAPTURE(millivolts);
    Bench bench;
    REQUIRE(bench.supply.switch_on());
    // Any moment of the timer's period will do.
    Bench::run(3ms);
    bench.probe.model.set_shorted(millivolts == 0);
    bench.probe.model.set_target_supply(millivolts);
    Bench::run(11ms);
    CHECK_FALSE(bench.supply.is_on());
    bench.probe.model.set_shorted(false);
    bench.probe.model.set_target_supply(0);
    Bench::run(200ms);
    CHECK_FALSE(bench.supply.is_on());
    CHECK(bench.supply.switch_on());
    Bench::run(200ms);
    CHECK(bench.supply.is_on());
  }
}

TEST_CASE("the power does not stay on into a short circuit") {
  Bench bench;
  bench.probe.model.set_shorted(true);
  CHECK_FALSE(bench.supply.switch_on());
  CHECK_FALSE(bench.probe.model.drives_target());
}

TEST_CASE("without a converter there are no voltages and no power") {
  SUBCASE("it never answers") {
    RunningProbe probe;
    probe.model.break_adc();
    TargetSupply supply;
    CHECK_FALSE(supply.millivolts().has_value());
    CHECK_FALSE(supply.reset_is_high());
    CHECK_FALSE(supply.switch_on());
  }
  SUBCASE("it stops while the power is on") {
    Bench bench;
    REQUIRE(bench.supply.switch_on());
    bench.probe.model.break_adc();
    Bench::run(11ms);
    CHECK_FALSE(bench.supply.is_on());
  }
}

TEST_CASE("a restart of the probe takes its own power off the target, and nobody else's") {
  using simulator::ProbeModel;
  constexpr std::uint32_t kFiftyMilliseconds = chip::ClockTree::kHclkHz / 20 / 3;  // Three a pass.
  Bench bench;
  REQUIRE(bench.supply.switch_on());
  ProbeModel restarted{bench.probe.model, ProbeModel::ResetKind::Watchdog};
  CHECK(restarted.supply_millivolts() > 3'000);
  restarted.spin(kFiftyMilliseconds);
  CHECK(restarted.supply_millivolts() < 10);

  bench.probe.model.set_target_supply(1'800);
  ProbeModel again{bench.probe.model, ProbeModel::ResetKind::Watchdog};
  again.spin(kFiftyMilliseconds);
  CHECK(again.supply_millivolts() == doctest::Approx(1'800));
}
