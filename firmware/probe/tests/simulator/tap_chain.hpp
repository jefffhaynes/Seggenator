/// Simulated JTAG devices, and the scan chain that joins them.

#pragma once

#include <cstdint>
#include <deque>
#include <functional>
#include <initializer_list>
#include <map>
#include <optional>
#include <vector>

#include "simulator/jtag_target.hpp"

namespace dseg::simulator {

/// One device on a chain: its instructions, and the data registers they select. The controller
/// that moves the bits is the chain's.
class Tap {
 public:
  /// The contents of a data register, lowest bit first out.
  struct Contents {
    std::uint64_t bits;
    unsigned length;
  };

  explicit Tap(unsigned instruction_length) : instruction_length_{instruction_length} {}
  Tap(const Tap&) = delete;
  Tap& operator=(const Tap&) = delete;
  virtual ~Tap() = default;

  [[nodiscard]] unsigned instruction_length() const { return instruction_length_; }
  /// All ones, in any device.
  [[nodiscard]] std::uint64_t bypass() const {
    return (std::uint64_t{1} << instruction_length_) - 1;
  }

  /// The instruction that Test-Logic-Reset leaves: IDCODE, or BYPASS in a device without one.
  [[nodiscard]] virtual std::uint64_t reset_instruction() const = 0;
  /// Capture-DR: what the register that `instruction` selects holds.
  virtual Contents capture(std::uint64_t instruction) = 0;
  /// Update-DR: what was shifted into it.
  virtual void update(std::uint64_t /*instruction*/, std::uint64_t /*bits*/) {}

 private:
  unsigned instruction_length_;
};

/// A device that has nothing but BYPASS and perhaps an IDCODE.
class PlainTap final : public Tap {
 public:
  PlainTap(unsigned instruction_length, std::optional<std::uint32_t> idcode)
      : Tap{instruction_length}, idcode_{idcode} {}

  [[nodiscard]] std::uint64_t reset_instruction() const override {
    return idcode_ ? kIdcode : bypass();
  }
  Contents capture(std::uint64_t instruction) override;

 private:
  static constexpr std::uint64_t kIdcode = 0b01;

  std::optional<std::uint32_t> idcode_;
};

/// An Arm JTAG debug port (JTAG-DP) with one access port that reaches a small memory. Its
/// instruction register has 4 bits or 8.
///
/// Each scan of DPACC or APACC answers with the result of the read before it, or with WAIT, in
/// which case the access that came with the scan is dropped.
class DebugPortTap final : public Tap {
 public:
  static constexpr std::uint32_t kIdcodeValue = 0x4BA0'0477;

  explicit DebugPortTap(unsigned instruction_length = 4) : Tap{instruction_length} {}

  /// Answers the next `scans` accesses with WAIT.
  void wait_for(unsigned scans) { waits_ = scans; }

  [[nodiscard]] std::uint64_t reset_instruction() const override { return named(kIdcode); }
  Contents capture(std::uint64_t instruction) override;
  void update(std::uint64_t instruction, std::uint64_t bits) override;

  /// The access port's memory, by address.
  std::map<std::uint32_t, std::uint32_t> memory;
  /// The debug port's SELECT.
  std::uint32_t select = 0;
  /// What was written to ABORT.
  std::vector<std::uint32_t> aborts;

 private:
  // With an instruction register of 8 bits. A shorter one takes the lower halves.
  static constexpr std::uint64_t kAbort = 0b1111'1000;
  static constexpr std::uint64_t kDebugPort = 0b1111'1010;
  static constexpr std::uint64_t kAccessPort = 0b1111'1011;
  static constexpr std::uint64_t kIdcode = 0b1111'1110;

  /// What `instruction` is in this device's register.
  [[nodiscard]] std::uint64_t named(std::uint64_t instruction) const {
    return instruction & bypass();
  }
  [[nodiscard]] std::uint32_t read(bool access_port, unsigned address);
  void write(bool access_port, unsigned address, std::uint32_t value);

  unsigned waits_ = 0;
  bool waiting_ = false;
  std::uint32_t result_ = 0;
  std::uint32_t control_ = 0;
  std::uint32_t transfer_address_ = 0;
};

/// Devices in a row between the probe's TDI and TDO, with the TAP controller they all follow.
class TapChain final : public JtagTarget {
 public:
  /// The first of `taps` is the one nearest TDO. They have to outlive the chain.
  TapChain(std::initializer_list<std::reference_wrapper<Tap>> taps);

  void clock_rose(bool mode_select, bool data) override;
  [[nodiscard]] bool data_out() const override;

  /// Whether the controller is in Run-Test/Idle, where accesses start and end.
  [[nodiscard]] bool idle() const { return state_ == State::Idle; }
  /// Clocks spent there.
  [[nodiscard]] unsigned idle_clocks() const { return idle_clocks_; }
  /// Scans that loaded instructions.
  [[nodiscard]] unsigned instruction_scans() const { return instruction_scans_; }
  [[nodiscard]] std::uint64_t instruction(std::size_t device) const {
    return devices_.at(device).instruction;
  }

  /// Puts the controller in Run-Test/Idle and every device's reset instruction in place, as a
  /// target that resets itself does.
  void reset();

 private:
  enum class State : std::uint8_t {
    Reset,
    Idle,
    SelectData,
    CaptureData,
    ShiftData,
    Exit1Data,
    PauseData,
    Exit2Data,
    UpdateData,
    SelectInstruction,
    CaptureInstruction,
    ShiftInstruction,
    Exit1Instruction,
    PauseInstruction,
    Exit2Instruction,
    UpdateInstruction,
  };

  struct Device {
    std::reference_wrapper<Tap> tap;
    std::uint64_t instruction;
    std::deque<bool> shift;
  };

  [[nodiscard]] static State next(State state, bool mode_select);
  void enter(State state);
  void load(Device& device, Tap::Contents contents);
  [[nodiscard]] static std::uint64_t value(const Device& device);

  std::vector<Device> devices_;
  State state_ = State::Reset;
  unsigned idle_clocks_ = 0;
  unsigned instruction_scans_ = 0;
};

}  // namespace dseg::simulator
