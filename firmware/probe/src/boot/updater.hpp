#pragma once

#include <cstddef>
#include <cstdint>
#include <expected>
#include <span>

#include "boot/image.hpp"
#include "chip/flash.hpp"

namespace dseg::boot {

enum class UpdateError : std::uint8_t {
  WrongImage,  ///< It does not begin like an application for this probe.
  TooLong,     ///< It does not fit, or goes on after the end that it states.
  OutOfOrder,  ///< A block is missing, or came twice.
  NotStarted,  ///< The host says that it is done, but there is no image.
  Incomplete,  ///< The host says that it is done before the end that the image states.
  Erase,
  Program,
};

/// Takes a new application from the host, block by block, and puts it into flash.
///
/// Whatever interrupts it, the probe never starts half an application. The old one goes only when
/// the new one's first page has arrived and looks right. That page is then the last to be
/// programmed, after the record, so until then there is no beginning to start from. It also states
/// how long the image is, and nothing shorter or longer is taken for complete.
class Updater {
 public:
  using Result = std::expected<void, UpdateError>;

  /// Takes the next block, of any length. Block 0 starts from the beginning, whatever came
  /// before; the others have to follow each other.
  [[nodiscard]] Result write(std::uint16_t block, std::span<const std::uint8_t> data);

  /// Completes the image after its last block.
  [[nodiscard]] Result finish();

  /// Forgets a download that has not been finished: the host has given it up. The next one has to
  /// start from the beginning.
  void abandon() { receiving_ = false; }

  /// Whether an image is complete and no other has begun to arrive since.
  [[nodiscard]] bool finished() const { return finished_; }

 private:
  [[nodiscard]] Result take(std::span<const std::uint8_t> data);
  /// Whether the bytes so far, of which the page buffer holds the last, can belong to an
  /// application. Changes nothing in flash.
  [[nodiscard]] Result check();
  /// Moves the full page buffer into flash, or sets it aside if it is the first.
  [[nodiscard]] Result store_page();

  chip::Flash::PageData page_{};
  std::size_t filled_ = 0;
  chip::Flash::PageData first_page_{};
  /// Bytes in flash or in `first_page_`.
  std::uint32_t stored_ = 0;
  /// The length that the image states. Known once `check` has seen the first page.
  std::uint32_t length_ = 0;
  std::uint16_t next_block_ = 0;
  bool receiving_ = false;
  bool finished_ = false;
};

}  // namespace dseg::boot
