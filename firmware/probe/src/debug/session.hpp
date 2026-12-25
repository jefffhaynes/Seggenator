/// Debug sessions: which wire is active, and register transfers on it.
///
/// Each host protocol has a `Session` of its own, because different programs may use them, and what
/// one of them sets up should not surprise the other. They share the `Cable`, which one of them
/// uses at a time.

#pragma once

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <variant>

#include "board/board.hpp"
#include "core/byte_io.hpp"
#include "debug/jtag.hpp"
#include "debug/jtag_chain.hpp"
#include "debug/pin_set.hpp"
#include "debug/swd.hpp"
#include "debug/transfer.hpp"

namespace dseg::debug {

enum class Wire : std::uint8_t { None, Swd, Jtag };

/// What to do about answers that say "not yet".
struct RetryOptions {
  /// Repeats of an access that was answered WAIT.
  std::uint16_t wait = 100;
  /// Repeats of a read that waits for a value.
  std::uint16_t match = 0;
  /// Which bits a read that waits for a value compares.
  std::uint32_t match_mask = 0;
};

class Session;

/// The cable to the target, and who uses it.
///
/// The session that connected last does. The one before is over then, and its host's next access
/// fails, instead of going on with registers that somebody else has changed since. Refusing the
/// newcomer would be the other way, but a program that has crashed would keep the probe to itself.
class Cable {
 public:
  Cable() = default;

  /// The wire of the session that uses the cable.
  [[nodiscard]] Wire wire() const;

 private:
  friend class Session;

  [[nodiscard]] bool used_by_other_than(const Session& session) const {
    return user_ != nullptr && user_ != &session;
  }

  Session* user_ = nullptr;
  board::TargetReset reset_;
};

class Session {
 public:
  /// Retrying stops after this long, however many tries the host allows: the probe answers no
  /// one else meanwhile, and hosts give up on a probe that is silent for a second.
  static constexpr std::chrono::milliseconds kLongestRetry{500};

  /// `cable` has to outlive this object.
  explicit Session(Cable& cable) : cable_{cable} {}
  /// Ends the session.
  ~Session();
  Session(const Session&) = delete;
  Session& operator=(const Session&) = delete;

  /// Starts a session on `wire`, ending any other on the cable first.
  void connect(Wire wire);
  /// Ends the session and lets go of the target, its reset included. Does nothing if another one
  /// uses the cable.
  void disconnect();
  /// `None` also after another session has taken the cable.
  [[nodiscard]] Wire wire() const;

  /// Pulls the target's nRESET low, or lets go of it. That works before a session, too, and
  /// `connect` leaves the line as it is: a host may want to connect to a target in reset. False if
  /// another session uses the cable.
  [[nodiscard]] bool set_reset(bool asserted);

  /// Sets the clock of this session and the ones after it. Returns what it comes to, which without
  /// a session is what it would be in SWD.
  std::uint32_t set_clock(std::uint32_t hz);
  /// See `Swd::set_late_sampling`. False without an SWD session, too.
  [[nodiscard]] bool set_late_sampling(bool late);

  /// The options of this session and the ones after it.
  [[nodiscard]] const SwdOptions& swd_options() const { return swd_options_; }
  void set_swd_options(const SwdOptions& options);
  /// Clocks after each access, on either wire.
  void set_idle_cycles(std::uint8_t cycles);
  [[nodiscard]] const RetryOptions& retries() const { return retries_; }
  void set_retries(const RetryOptions& retries) { retries_ = retries; }

  /// Describes the scan chain to this session and the ones after it, and picks device 0. False,
  /// and no change, if there can be no such chain.
  [[nodiscard]] bool set_jtag_chain(std::span<const std::uint8_t> instruction_lengths);
  /// Picks the device on the scan chain that the next batch of accesses goes to. In SWD, where
  /// there is only one, any will do. False if the chain has no such device. See `Jtag::select`.
  [[nodiscard]] bool select(std::size_t device);

  /// Puts the lines in `chosen` at the levels in `levels`, and returns those that are the probe's
  /// to set: without a session only nRESET, and none if another one uses the cable.
  PinSet set_pins(PinSet levels, PinSet chosen);
  /// Sends raw bits on SWDIO or TMS, lowest first. False if there is no session.
  [[nodiscard]] bool send(std::span<const std::uint8_t> bits, std::size_t count);
  /// See `Swd::receive`. False if there is no SWD session.
  [[nodiscard]] bool receive(std::span<std::uint8_t> bits, std::size_t count, Swd::NextDriver next);
  /// See `Jtag::exchange`. False if there is no JTAG session, too.
  [[nodiscard]] bool exchange(bool tms, std::span<const std::uint8_t> tdi,
                              std::span<std::uint8_t> tdo, std::size_t count);
  /// See `Jtag::read_idcode`. Nothing if there is no JTAG session, either.
  [[nodiscard]] std::optional<std::uint32_t> read_idcode();

  /// One access, repeated while the target answers WAIT. If it is a posted read, the value
  /// belongs to the posted read before it.
  [[nodiscard]] Answer access(Request request, std::uint32_t data = 0);
  /// Whether this is a read whose value only comes with the next access.
  [[nodiscard]] bool posts(Request request) const {
    return request.read() && (request.access_port() || wire() == Wire::Jtag);
  }

 private:
  [[nodiscard]] Answer access_once(Request request, std::uint32_t data);

  Cable& cable_;
  std::uint32_t hz_ = 4'000'000;
  SwdOptions swd_options_;
  RetryOptions retries_;
  JtagChain chain_;
  std::variant<std::monostate, Swd, Jtag> wire_;
};

/// Runs operations in order, and hides from the host that reads are posted: every read returns
/// the value of the register it names.
///
/// After `Session::select`, give it each operation in turn, then call `finish`, which collects
/// the last posted read, or makes sure that the last write went through.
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
  [[nodiscard]] bool run(const Operation& operation);

  [[nodiscard]] Result finish();

 private:
  [[nodiscard]] bool post_read(Request request);
  [[nodiscard]] bool collect_posted_read();
  [[nodiscard]] bool read(Request request);
  [[nodiscard]] bool wait_for_value(const Operation& operation);
  [[nodiscard]] bool write(const Operation& operation);

  /// Notes how an access ended. True if it was OK.
  [[nodiscard]] bool check(Ack ack);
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
