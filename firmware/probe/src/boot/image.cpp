#include "boot/image.hpp"

#include <algorithm>

#include "chip/checksum.hpp"
#include "core/byte_io.hpp"

namespace dseg::boot {
namespace {

using chip::Checksum;
using chip::Flash;
using chip::FlashPage;
using chip::FlashSector;
using chip::Handoff;

constexpr FlashPage kRecordPage = FlashPage::containing<Handoff::kImageRecord>();

/// The first word of a record.
constexpr std::uint32_t kSignature = 0x1D3A'6E01;
/// The first word of a page that says only that the application is being replaced.
constexpr std::uint32_t kReplacing = 0x1D3A'6E00;

/// The first words of an image: the first instruction, the image's length, and the table in which
/// the core looks up its handlers.
class Beginning {
 public:
  /// What is in flash at the application's place.
  Beginning()
      : instruction_{Flash::word(Image::kStart)},
        length_{Flash::word(Image::kStart + 4)},
        exception_handler_{Flash::word(Image::kStart + 12)} {}

  explicit Beginning(Image::PageData first_page) {
    core::ByteReader words{first_page};
    instruction_ = words.u32();
    length_ = words.u32();
    // The handler for number 2, the non-maskable interrupt. The exceptions' is number 3.
    static_cast<void>(words.u32());
    exception_handler_ = words.u32();
  }

  /// Whether an application begins like this, and not text, say, or another program.
  [[nodiscard]] bool is_application() const {
    constexpr std::uint32_t kOpcode = 0x7F;
    constexpr std::uint32_t kJump = 0x6F;
    return (instruction_ & kOpcode) == kJump && length_ != 0 &&
           exception_handler_ >= Handoff::kApplicationStart &&
           exception_handler_ < Handoff::kApplicationEnd;
  }

  [[nodiscard]] std::uint32_t length() const { return length_; }

 private:
  std::uint32_t instruction_ = 0;
  std::uint32_t length_ = 0;
  std::uint32_t exception_handler_ = 0;
};

/// The page that holds the record, to be programmed.
class RecordPage {
 public:
  explicit RecordPage(std::uint32_t signature, std::uint32_t length = 0,
                      std::uint32_t checksum = 0) {
    core::ByteWriter out{data_};
    out.u32(signature);
    out.u32(length);
    out.u32(checksum);
    std::ranges::fill(out.reserve(out.space()), std::uint8_t{0xFF});
  }

  /// Whether nothing has been programmed there since it was last erased, not even in part.
  [[nodiscard]] static bool blank() {
    for (std::uint32_t offset = 0; offset < FlashPage::kSize; offset += 4) {
      if (Flash::word(kRecordPage.address() + offset) != Flash::kErased) {
        return false;
      }
    }
    return true;
  }

  [[nodiscard]] Flash::Result program() const { return Flash::program(kRecordPage, data_); }

 private:
  Flash::PageData data_{};
};

}  // namespace

Image::State Image::state() {
  if (RecordPage::blank()) {
    return Beginning{}.is_application() ? State::Good : State::Missing;
  }
  const std::uint32_t length = Flash::word(Handoff::kImageRecord + 4);
  if (Flash::word(Handoff::kImageRecord) != kSignature || length == 0 || length > kLargest ||
      length % 4 != 0) {
    return State::Damaged;
  }
  Checksum checksum;
  for (std::uint32_t offset = 0; offset < length; offset += 4) {
    checksum.add(Flash::word(kStart + offset));
  }
  return checksum.value() == Flash::word(Handoff::kImageRecord + 8) ? State::Good : State::Damaged;
}

std::optional<std::uint32_t> Image::stated_length(PageData first_page) {
  const Beginning beginning{first_page};
  if (!beginning.is_application()) {
    return std::nullopt;
  }
  return beginning.length();
}

Flash::Result Image::discard() {
  // An erasure that is cut short may leave the beginning readable. An image with a record would
  // not match it any more; one without needs something there that tells.
  if (RecordPage::blank()) {
    if (const auto result = RecordPage{kReplacing}.program(); !result) {
      return result;
    }
  }
  constexpr FlashSector kFirst = FlashSector::containing<kStart>();
  if (const auto result = Flash::erase(kFirst); !result) {
    return result;
  }
  constexpr FlashSector kLast = FlashSector::containing<Handoff::kImageRecord>();
  return Flash::erase(kLast);
}

Flash::Result Image::describe(PageData first_page, std::uint32_t length) {
  Checksum checksum;
  core::ByteReader words{first_page};
  while (words.remaining() > 0) {
    checksum.add(words.u32());
  }
  for (std::uint32_t offset = FlashPage::kSize; offset < length; offset += 4) {
    checksum.add(Flash::word(kStart + offset));
  }
  return RecordPage{kSignature, length, checksum.value()}.program();
}

}  // namespace dseg::boot
