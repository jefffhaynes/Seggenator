#pragma once

#include <optional>
#include <string>
#include <string_view>
#include <utility>

#include "simulator/failure.hpp"
#include "simulator/swd_target.hpp"

namespace dseg::simulator {

/// A target that drives SWDIO by a script and writes down what the probe does. Both are strings
/// with one character for each clock: `0`, `1`, or `.` for not driving the line.
class ScriptedTarget final : public SwdTarget {
 public:
  explicit ScriptedTarget(std::string script = {}) : script_{std::move(script)} {}

  void clock_rose(std::optional<bool> probe) override {
    if (probe && driving()) {
      throw Failure{"the probe and the target drove SWDIO at the same time"};
    }
    if (probe) {
      seen_ += *probe ? '1' : '0';
    } else {
      seen_ += '.';
    }
  }

  [[nodiscard]] std::optional<bool> driving() const override {
    if (seen_.size() >= script_.size() || script_[seen_.size()] == '.') {
      return std::nullopt;
    }
    return script_[seen_.size()] == '1';
  }

  /// What the probe drove at each clock so far.
  [[nodiscard]] std::string_view seen() const { return seen_; }

 private:
  std::string script_;
  std::string seen_;
};

}  // namespace dseg::simulator
