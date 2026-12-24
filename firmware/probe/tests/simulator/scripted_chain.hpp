#pragma once

#include <string>
#include <string_view>
#include <utility>

#include "simulator/jtag_target.hpp"

namespace dseg::simulator {

/// A target that drives TDO by a script and writes down the probe's TMS and TDI. All three are
/// strings of `0` and `1` with one character for each clock.
class ScriptedChain final : public JtagTarget {
 public:
  explicit ScriptedChain(std::string script = {}) : script_{std::move(script)} {}

  void clock_rose(bool mode_select, bool data) override {
    mode_select_ += mode_select ? '1' : '0';
    data_ += data ? '1' : '0';
  }

  [[nodiscard]] bool data_out() const override {
    return data_.size() >= script_.size() || script_[data_.size()] == '1';
  }

  /// What the probe sent so far.
  [[nodiscard]] std::string_view mode_select() const { return mode_select_; }
  [[nodiscard]] std::string_view data() const { return data_; }

 private:
  std::string script_;
  std::string mode_select_;
  std::string data_;
};

}  // namespace dseg::simulator
