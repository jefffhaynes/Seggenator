#include "debug/session.hpp"

#include <algorithm>

#include "chip/time.hpp"
#include "chip/watchdog.hpp"

namespace dseg::debug {

using chip::Deadline;
using chip::Watchdog;

Wire Cable::wire() const { return user_ == nullptr ? Wire::None : user_->wire(); }

Session::~Session() {
  if (set_reset(false)) {
    cable_.user_ = nullptr;
  }
}

void Session::connect(Wire wire) {
  // The old session has to be over before the new one takes the same lines.
  if (cable_.user_ != nullptr) {
    cable_.user_->wire_.emplace<std::monostate>();
  }
  cable_.user_ = wire == Wire::None ? nullptr : this;
  switch (wire) {
    case Wire::None:
      break;
    case Wire::Swd:
      wire_.emplace<Swd>(swd_options_, hz_);
      break;
    case Wire::Jtag:
      wire_.emplace<Jtag>(chain_, swd_options_.idle_cycles, hz_);
      break;
  }
}

void Session::disconnect() {
  if (!cable_.used_by_other_than(*this)) {
    connect(Wire::None);
    cable_.reset_.set_asserted(false);
  }
}

bool Session::set_reset(bool asserted) {
  if (cable_.used_by_other_than(*this)) {
    return false;
  }
  cable_.reset_.set_asserted(asserted);
  return true;
}

Wire Session::wire() const {
  if (std::holds_alternative<Swd>(wire_)) {
    return Wire::Swd;
  }
  return std::holds_alternative<Jtag>(wire_) ? Wire::Jtag : Wire::None;
}

std::uint32_t Session::set_clock(std::uint32_t hz) {
  hz_ = hz;
  if (auto* const swd = std::get_if<Swd>(&wire_)) {
    return swd->set_clock(hz);
  }
  if (auto* const jtag = std::get_if<Jtag>(&wire_)) {
    return jtag->set_clock(hz);
  }
  return WireClock{Swd::kSource, hz}.hz();
}

void Session::set_swd_options(const SwdOptions& options) {
  swd_options_ = options;
  if (auto* const swd = std::get_if<Swd>(&wire_)) {
    swd->set_options(options);
  }
}

void Session::set_idle_cycles(std::uint8_t cycles) {
  SwdOptions options = swd_options_;
  options.idle_cycles = cycles;
  set_swd_options(options);
  if (auto* const jtag = std::get_if<Jtag>(&wire_)) {
    jtag->set_idle_cycles(cycles);
  }
}

bool Session::set_late_sampling(bool late) {
  auto* const swd = std::get_if<Swd>(&wire_);
  return swd != nullptr && swd->set_late_sampling(late);
}

bool Session::set_jtag_chain(std::span<const std::uint8_t> instruction_lengths) {
  if (!chain_.configure(instruction_lengths)) {
    return false;
  }
  if (auto* const jtag = std::get_if<Jtag>(&wire_)) {
    jtag->set_chain(chain_);
  }
  return true;
}

bool Session::select(std::size_t device) {
  auto* const jtag = std::get_if<Jtag>(&wire_);
  return jtag == nullptr || jtag->select(device);
}

PinSet Session::set_pins(PinSet levels, PinSet chosen) {
  constexpr PinSet kReset{PinSet::kReset};
  if (cable_.used_by_other_than(*this)) {
    return PinSet{0};
  }
  if (chosen.has(PinSet::kReset)) {
    cable_.reset_.set_asserted(!levels.has(PinSet::kReset));
  }
  switch (wire()) {
    case Wire::Swd:
      Swd::set_pins(levels, chosen);
      return chosen.both(kReset.either(Swd::kPins));
    case Wire::Jtag:
      Jtag::set_pins(levels, chosen);
      return chosen.both(kReset.either(Jtag::kPins));
    case Wire::None:
      break;
  }
  return chosen.both(kReset);
}

bool Session::send(std::span<const std::uint8_t> bits, std::size_t count) {
  // At the slowest clock a long sequence takes longer than the watchdog waits, so it goes out in
  // pieces of a quarter of a second at most.
  constexpr std::size_t kPiece = 256;
  while (count > 0) {
    const std::size_t piece = std::min(count, kPiece);
    Watchdog::feed();
    if (const auto* const swd = std::get_if<Swd>(&wire_)) {
      swd->send(bits, piece);
    } else if (auto* const jtag = std::get_if<Jtag>(&wire_)) {
      jtag->send(bits, piece);
    } else {
      return false;
    }
    bits = bits.subspan(Swd::bytes_for(piece));
    count -= piece;
  }
  return true;
}

bool Session::receive(std::span<std::uint8_t> bits, std::size_t count, Swd::NextDriver next) {
  const auto* const swd = std::get_if<Swd>(&wire_);
  if (swd == nullptr) {
    return false;
  }
  Watchdog::feed();
  swd->receive(bits, count, next);
  return true;
}

bool Session::exchange(bool tms, std::span<const std::uint8_t> tdi, std::span<std::uint8_t> tdo,
                       std::size_t count) {
  auto* const jtag = std::get_if<Jtag>(&wire_);
  if (jtag == nullptr) {
    return false;
  }
  Watchdog::feed();
  return jtag->exchange(tms, tdi, tdo, count);
}

std::optional<std::uint32_t> Session::read_idcode() {
  auto* const jtag = std::get_if<Jtag>(&wire_);
  if (jtag == nullptr) {
    return std::nullopt;
  }
  Watchdog::feed();
  return jtag->read_idcode();
}

Answer Session::access_once(Request request, std::uint32_t data) {
  // An access takes up to 0.3 s at the slowest clock with the most idle cycles, and a batch has
  // hundreds, so each one feeds the watchdog.
  Watchdog::feed();
  if (const auto* const swd = std::get_if<Swd>(&wire_)) {
    return swd->access(request, data);
  }
  if (auto* const jtag = std::get_if<Jtag>(&wire_)) {
    return jtag->access(request, data);
  }
  return {.ack = Ack::NoResponse};
}

Answer Session::access(Request request, std::uint32_t data) {
  Answer answer = access_once(request, data);
  if (answer.ack != Ack::Wait) {
    return answer;
  }
  const Deadline patience{kLongestRetry};
  for (std::uint32_t retry = 0; retry < retries_.wait && !patience.expired(); ++retry) {
    answer = access_once(request, data);
    if (answer.ack != Ack::Wait) {
      break;
    }
  }
  return answer;
}

bool Batch::run(const Operation& operation) {
  if (ack_ != Ack::Ok) {
    return false;
  }
  const Request request = operation.request;
  if (request.sets_match_mask()) {
    RetryOptions retries = session_.retries();
    retries.match_mask = operation.data;
    session_.set_retries(retries);
    complete();
    return true;
  }
  // One posted read collects the value of the one before it, so a run of them costs one access
  // each.
  if (session_.posts(request) && !request.waits_for_value()) {
    return post_read(request);
  }
  if (!collect_posted_read()) {
    return false;
  }
  if (!request.read()) {
    return write(operation);
  }
  return request.waits_for_value() ? wait_for_value(operation) : read(request);
}

Batch::Result Batch::finish() {
  if (ack_ == Ack::Ok) {
    if (read_posted_) {
      collect_posted_read();
    } else if (write_unchecked_) {
      check(session_.access(Request::read_buffer()).ack);
    }
  }
  return {.completed = completed_, .ack = ack_};
}

bool Batch::post_read(Request request) {
  const Answer previous = session_.access(request);
  if (!check(previous.ack)) {
    return false;
  }
  if (read_posted_) {
    values_.u32(previous.value);
    complete();
  }
  read_posted_ = true;
  write_unchecked_ = false;
  return true;
}

bool Batch::collect_posted_read() {
  if (!read_posted_) {
    return true;
  }
  read_posted_ = false;
  return read(Request::read_buffer());
}

bool Batch::read(Request request) {
  const Answer answer = session_.access(request);
  if (!check(answer.ack)) {
    return false;
  }
  values_.u32(answer.value);
  complete();
  write_unchecked_ = false;
  return true;
}

bool Batch::wait_for_value(const Operation& operation) {
  const Request request = operation.request;
  const Deadline patience{Session::kLongestRetry};
  std::uint32_t tries_left = session_.retries().match + 1U;
  while (true) {
    Answer answer = session_.access(request);
    if (answer.ack == Ack::Ok && session_.posts(request)) {
      answer = session_.access(Request::read_buffer());
    }
    if (!check(answer.ack)) {
      return false;
    }
    if ((answer.value & session_.retries().match_mask) == operation.data) {
      complete();
      write_unchecked_ = false;
      return true;
    }
    --tries_left;
    if (tries_left == 0 || patience.expired()) {
      return check(Ack::Mismatch);
    }
  }
}

bool Batch::write(const Operation& operation) {
  if (!check(session_.access(operation.request, operation.data).ack)) {
    return false;
  }
  complete();
  write_unchecked_ = true;
  return true;
}

bool Batch::check(Ack ack) {
  ack_ = ack;
  return ack == Ack::Ok;
}

}  // namespace dseg::debug
