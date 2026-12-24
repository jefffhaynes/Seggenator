#pragma once

#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <utility>
#include <vector>

#include "boot/image.hpp"
#include "boot/launcher.hpp"
#include "chip/clock_tree.hpp"
#include "chip/time.hpp"
#include "core/byte_io.hpp"
#include "simulator/failure.hpp"
#include "simulator/probe_model.hpp"

namespace dseg::simulator {

/// A simulated probe that goes through resets, with the bootloader in its flash.
class BootingProbe {
 public:
  using ResetKind = ProbeModel::ResetKind;

  BootingProbe() : model_{std::make_unique<ProbeModel>()}, installed_{*model_} {}

  [[nodiscard]] ProbeModel& model() { return *model_; }
  [[nodiscard]] FlashModel& flash() { return model_->flash(); }

  void reset(ResetKind kind) {
    auto next = std::make_unique<ProbeModel>(*model_, kind);
    installed_.emplace(*next);
    model_ = std::move(next);
  }

  /// Runs the bootloader's `main` up to its decision. Returns why it stays, or nothing if it has
  /// started the application.
  std::optional<boot::StayReason> start() {
    const auto reason = boot::Launcher::reason_to_stay();
    if (reason) {
      return reason;
    }
    try {
      boot::Launcher::start_application();
    } catch (const ProgramStarted& program) {
      if (program.address() != boot::Image::kStart || !model_->as_after_reset()) {
        throw Failure{"the application was not started as a reset would"};
      }
      if (!model_->watchdog_running()) {
        throw Failure{"the application was started without a watchdog"};
      }
    }
    return std::nullopt;
  }

  std::optional<boot::StayReason> reset_and_start(ResetKind kind) {
    reset(kind);
    return start();
  }

  /// Starts the clocks for writing flash, as the bootloader does once it has decided to stay.
  static void prepare_flash() {
    if (!chip::ClockTree::start(chip::ClockTree::Speed::Update)) {
      throw Failure{"the clocks did not start"};
    }
    chip::UpdateClock::start();
  }

  /// The bytes in flash from the start of the application.
  [[nodiscard]] std::vector<std::uint8_t> application(std::size_t size) {
    std::vector<std::uint8_t> bytes(size);
    for (std::uint32_t offset = 0; offset < size; ++offset) {
      const std::uint32_t address = boot::Image::kStart + offset;
      bytes[offset] = static_cast<std::uint8_t>(flash().read(address) >> (8 * (address % 4)));
    }
    return bytes;
  }

 private:
  std::unique_ptr<ProbeModel> model_;
  std::optional<platform::InstalledMachine> installed_;
};

/// Makes up applications.
class SampleImage {
 public:
  /// `size` bytes that begin as an application does. Different seeds give different images.
  static std::vector<std::uint8_t> make(std::size_t size, std::uint8_t seed = 1) {
    std::vector<std::uint8_t> image(size);
    std::uint32_t state = seed;
    for (std::uint8_t& byte : image) {
      state = (state * 1'664'525) + 1'013'904'223;
      byte = static_cast<std::uint8_t>(state >> 24);
    }
    core::ByteWriter beginning{image};
    // A jump over the vector table, the image's length, and the table's first two handlers.
    beginning.u32(0x5110'006F);
    beginning.u32(static_cast<std::uint32_t>(size));
    beginning.u32(0x0000'8320);
    beginning.u32(0x0000'8320);
    return image;
  }
};

}  // namespace dseg::simulator
