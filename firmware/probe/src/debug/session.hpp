/// The debug session: which wire is active, and register transfers on it.
///
/// Every host protocol drives the target through one `Session`, so they agree on what state it
/// is in.

#pragma once

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <span>
#include <variant>

#include "core/byte_io.hpp"
#include "debug/swd.hpp"
#include "debug/transfer.hpp"

namespace dseg::debug {

enum class Wire : std::uint8_t { None, Swd };

/// What to do about answers that say "not yet".
struct RetryOptions {
  /// Repeats of an access that was answered WAIT.
  std::uint16_t wait = 100;
  /// Repeats of a read that waits for a value.
  std::uint16_t match = 0;
  /// Which bits a read that waits for a value compares.
  std::uint32_t match_mask = 0;
};

class Session {
 public:
  /// Retrying stops after this long, however many tries the host allows: the probe answers no
  /// one else meanwhile, and hosts give up on a probe that is silent for a second.
  static constexpr std::chrono::milliseconds kLongestRetry{500};

  Session() = default;

  /// Starts a session on `wire`, ending any other first.
  void connect(Wire wire);
  /// Ends the session and lets go of the target.
  void disconnect() { connect(Wire::None); }
  [[nodiscard]] Wire wire() const;

  /// Sets the clock of this session and the ones after it.
  void set_clock(std::uint32_t hz);
  /// See `Swd::set_sampling`. False if there is no SWD session.
  [[nodiscard]] bool set_sampling(chip::Spi::Sampling sampling);

  /// The options of this session and the ones after it.
  [[nodiscard]] const SwdOptions& swd_options() const { return swd_options_; }
  void set_swd_options(const SwdOptions& options);
  [[nodiscard]] const RetryOptions& retries() const { return retries_; }
  void set_retries(const RetryOptions& retries) { retries_ = retries; }

  /// Clocks raw bits, lowest first. False if there is no SWD session to do it on.
  [[nodiscard]] bool send(std::span<const std::uint8_t> bits, std::size_t count);
  [[nodiscard]] bool receive(std::span<std::uint8_t> bits, std::size_t count);

  /// One access, repeated while the target answers WAIT. If it is a posted read, the value
  /// belongs to the posted read before it.
  [[nodiscard]] Answer access(Request request, std::uint32_t data = 0);

 private:
  [[nodiscard]] Answer access_once(Request request, std::uint32_t data) const;

  std::uint32_t hz_ = 4'000'000;
  SwdOptions swd_options_;
  RetryOptions retries_;
  std::variant<std::monostate, Swd> wire_;
};

/// Runs operations in order, and hides from the host that reads are posted: every read returns
/// the value of the register it names.
///
/// Give it each operation in turn, then call `finish`, which collects the last posted read, or
/// makes sure that the last write went through.
class Batch {
 public:
  struct Result {
    /// Operations that completed.
    std::uint16_t completed;
    /// How the last one that was tried ended.
    Ack ack;
  };

  /// Appends the values read to `values`. The caller makes sure that they fit.
  Batch(Session& session, core::ByteWriter& values) : session_{session}, values_{values} {}

  /// Runs one operation. False if the batch has failed, now or earlier; it then ignores
  /// operations.
  bool run(const Operation& operation);

  [[nodiscard]] Result finish();

 private:
  bool post_read(Request request);
  bool collect_posted_read();
  bool read(Request request);
  bool wait_for_value(const Operation& operation);
  bool write(const Operation& operation);

  /// Notes how an access ended. True if it was OK.
  bool check(Ack ack);
  void complete() { ++completed_; }

  Session& session_;
  core::ByteWriter& values_;
  std::uint16_t completed_ = 0;
  Ack ack_ = Ack::Ok;
  /// A posted read whose value has not been collected.
  bool read_posted_ = false;
  /// A write that no access has followed. A buffered write's error shows up only then.
  bool write_unchecked_ = false;
};

}  // namespace dseg::debug
