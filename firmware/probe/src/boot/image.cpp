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

/// The words that tell an application from anything else: the first instruction, and the address
/// of the handler for exceptions, which the core looks up in the table behind it.
class Beginning {
 public:
  static constexpr std::uint32_t kHandlerOffset = 3 * 4;

  constexpr Beginning(std::uint32_t instruction, std::uint32_t handler)
      : instruction_{instruction}, handler_{handler} {}

  [[nodiscard]] constexpr bool is_application() const {
    constexpr std::uint32_t kOpcode = 0x7F;
    constexpr std::uint32_t kJump = 0x6F;
    return (instruction_ & kOpcode) == kJump && handler_ >= Handoff::kApplicationStart &&
           handler_ < Handoff::kApplicationEnd;
  }

 private:
  std::uint32_t instruction_;
  std::uint32_t handler_;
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
    const Beginning beginning{Flash::word(kStart), Flash::word(kStart + Beginning::kHandlerOffset)};
    return beginning.is_application() ? State::Good : State::Missing;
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

bool Image::belongs_here(PageData first_page) {
  core::ByteReader instruction{first_page};
  core::ByteReader handler{first_page.subspan(Beginning::kHandlerOffset)};
  return Beginning{instruction.u32(), handler.u32()}.is_application();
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
