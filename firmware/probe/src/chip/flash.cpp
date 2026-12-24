#include "chip/flash.hpp"

#include "chip/flash_controller.hpp"
#include "core/byte_io.hpp"
#include "platform.hpp"

namespace dseg::chip {
namespace {

/// Programs run from flash at address 0. The controller only knows it by its other address.
constexpr std::uint32_t kControllerView = 0x0800'0000;

}  // namespace

std::uint32_t Flash::word(std::uint32_t address) { return RawRegister{address}.read(); }

Flash::Result Flash::erase(FlashSector sector) {
  {
    FlashController controller;
    if (!controller.unlocked()) {
      return std::unexpected{FlashError::Locked};
    }
    using Control = FlashController::Control;
    controller.change([](Control& control) { control.erase_sector = 1; });
    controller.set_address(kControllerView + sector.address());
    controller.change([](Control& control) { control.start = 1; });
    const Result result = controller.finish();
    controller.change([](Control& control) { control.erase_sector = 0; });
    if (!result) {
      return result;
    }
  }
  for (std::uint32_t offset = 0; offset < FlashSector::kSize; offset += 4) {
    if (word(sector.address() + offset) != kErased) {
      return std::unexpected{FlashError::Verify};
    }
  }
  return {};
}

Flash::Result Flash::program(FlashPage page, std::span<const std::uint8_t, FlashPage::kSize> data) {
  {
    FlashController controller;
    if (!controller.unlocked()) {
      return std::unexpected{FlashError::Locked};
    }
    using Control = FlashController::Control;
    controller.change([](Control& control) { control.program_page = 1; });
    Result result = controller.accept_word();
    core::ByteReader words{data};
    for (std::uint32_t offset = 0; offset < FlashPage::kSize && result; offset += 4) {
      platform::Bus::write(kControllerView + page.address() + offset, words.u32());
      result = controller.accept_word();
    }
    if (result) {
      controller.change([](Control& control) { control.start_page = 1; });
      result = controller.finish();
    }
    controller.change([](Control& control) { control.program_page = 0; });
    if (!result) {
      return result;
    }
  }
  core::ByteReader words{data};
  for (std::uint32_t offset = 0; offset < FlashPage::kSize; offset += 4) {
    if (word(page.address() + offset) != words.u32()) {
      return std::unexpected{FlashError::Verify};
    }
  }
  return {};
}

}  // namespace dseg::chip
