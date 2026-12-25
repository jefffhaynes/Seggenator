#include "simulator/tap_chain.hpp"

#include <array>
#include <ranges>
#include <utility>

namespace dseg::simulator {

Tap::Contents PlainTap::capture(std::uint64_t instruction) {
  if (idcode_ && instruction == kIdcode) {
    return {.bits = *idcode_, .length = 32};
  }
  return {.bits = 0, .length = 1};
}

Tap::Contents DebugPortTap::capture(std::uint64_t instruction) {
  constexpr std::uint64_t kDone = 0b010;
  constexpr std::uint64_t kWait = 0b001;
  constexpr unsigned kAccessLength = 35;
  if (instruction == named(kIdcode)) {
    return {.bits = kIdcodeValue, .length = 32};
  }
  if (instruction == named(kAbort)) {
    return {.bits = 0, .length = kAccessLength};
  }
  if (instruction != named(kDebugPort) && instruction != named(kAccessPort)) {
    return {.bits = 0, .length = 1};
  }
  waiting_ = waits_ > 0;
  if (waiting_) {
    --waits_;
    return {.bits = kWait, .length = kAccessLength};
  }
  return {.bits = (std::uint64_t{result_} << 3) | kDone, .length = kAccessLength};
}

void DebugPortTap::update(std::uint64_t instruction, std::uint64_t bits) {
  const auto value = static_cast<std::uint32_t>(bits >> 3);
  const auto address = static_cast<unsigned>(bits & 0b110) << 1;
  const bool is_read = (bits & 1) != 0;
  if (instruction == named(kAbort)) {
    if (!is_read && address == 0) {
      aborts.push_back(value);
    }
    return;
  }
  const bool access_port = instruction == named(kAccessPort);
  if ((!access_port && instruction != named(kDebugPort)) || waiting_) {
    return;
  }
  if (is_read) {
    result_ = read(access_port, address);
  } else {
    // A write leaves nothing worth reading.
    result_ = 0xBADB'AD00;
    write(access_port, address, value);
  }
}

std::uint32_t DebugPortTap::read(bool access_port, unsigned address) {
  constexpr std::uint32_t kPoweredUp = 0xA000'0000;
  if (access_port) {
    if (address != 0xC) {
      return address == 0x4 ? transfer_address_ : 0;
    }
    const std::uint32_t value = memory[transfer_address_];
    transfer_address_ += 4;
    return value;
  }
  switch (address) {
    case 0x4:
      return control_ | (control_ != 0 ? kPoweredUp : 0);
    case 0x8:
      return select;
    default:
      return 0;
  }
}

void DebugPortTap::write(bool access_port, unsigned address, std::uint32_t value) {
  if (access_port) {
    if (address == 0x4) {
      transfer_address_ = value;
    } else if (address == 0xC) {
      memory[transfer_address_] = value;
      transfer_address_ += 4;
    }
    return;
  }
  // There is nothing to write at 0 here. ABORT, which is there in SWD, has its own instruction.
  if (address == 0x4) {
    control_ = value;
  } else if (address == 0x8) {
    select = value;
  }
}

TapChain::TapChain(std::initializer_list<std::reference_wrapper<Tap>> taps) {
  for (const auto tap : taps) {
    devices_.push_back({.tap = tap, .instruction = tap.get().reset_instruction(), .shift = {}});
  }
}

void TapChain::reset() {
  enter(State::Reset);
  enter(State::Idle);
}

TapChain::State TapChain::next(State state, bool mode_select) {
  /// Where TMS low and high lead from each state.
  constexpr std::array<std::pair<State, State>, 16> kPaths{{
      /* Reset */ {State::Idle, State::Reset},
      /* Idle */ {State::Idle, State::SelectData},
      /* SelectData */ {State::CaptureData, State::SelectInstruction},
      /* CaptureData */ {State::ShiftData, State::Exit1Data},
      /* ShiftData */ {State::ShiftData, State::Exit1Data},
      /* Exit1Data */ {State::PauseData, State::UpdateData},
      /* PauseData */ {State::PauseData, State::Exit2Data},
      /* Exit2Data */ {State::ShiftData, State::UpdateData},
      /* UpdateData */ {State::Idle, State::SelectData},
      /* SelectInstruction */ {State::CaptureInstruction, State::Reset},
      /* CaptureInstruction */ {State::ShiftInstruction, State::Exit1Instruction},
      /* ShiftInstruction */ {State::ShiftInstruction, State::Exit1Instruction},
      /* Exit1Instruction */ {State::PauseInstruction, State::UpdateInstruction},
      /* PauseInstruction */ {State::PauseInstruction, State::Exit2Instruction},
      /* Exit2Instruction */ {State::ShiftInstruction, State::UpdateInstruction},
      /* UpdateInstruction */ {State::Idle, State::SelectData},
  }};
  const auto& [low, high] = kPaths.at(std::to_underlying(state));
  return mode_select ? high : low;
}

void TapChain::clock_rose(bool mode_select, bool data) {
  switch (state_) {
    case State::Idle:
      ++idle_clocks_;
      break;
    case State::CaptureData:
      for (Device& device : devices_) {
        load(device, device.tap.get().capture(device.instruction));
      }
      break;
    case State::CaptureInstruction:
      for (Device& device : devices_) {
        load(device, {.bits = 0b01, .length = device.tap.get().instruction_length()});
      }
      break;
    case State::ShiftData:
    case State::ShiftInstruction:
      // Every register moves one place towards TDO: the device nearest TDI takes TDI's level,
      // and every other one the bit that its neighbour gives up.
      for (Device& device : std::views::reverse(devices_)) {
        device.shift.push_back(data);
        data = device.shift.front();
        device.shift.pop_front();
      }
      break;
    default:
      break;
  }
  enter(next(state_, mode_select));
}

void TapChain::enter(State state) {
  state_ = state;
  for (Device& device : devices_) {
    if (state == State::Reset) {
      device.instruction = device.tap.get().reset_instruction();
    } else if (state == State::UpdateInstruction) {
      device.instruction = value(device);
    } else if (state == State::UpdateData) {
      device.tap.get().update(device.instruction, value(device));
    }
  }
  if (state == State::UpdateInstruction) {
    ++instruction_scans_;
  }
}

bool TapChain::data_out() const {
  const bool shifting = state_ == State::ShiftData || state_ == State::ShiftInstruction;
  // Outside the shift states nobody drives TDO, and it has a pull-up.
  return !shifting || devices_.empty() || devices_.front().shift.front();
}

void TapChain::load(Device& device, Tap::Contents contents) {
  device.shift.clear();
  for (unsigned bit = 0; bit < contents.length; ++bit) {
    device.shift.push_back(((contents.bits >> bit) & 1) != 0);
  }
}

std::uint64_t TapChain::value(const Device& device) {
  std::uint64_t bits = 0;
  unsigned position = 0;
  for (const bool bit : device.shift) {
    bits |= std::uint64_t{bit ? 1U : 0U} << position;
    ++position;
  }
  return bits;
}

}  // namespace dseg::simulator
