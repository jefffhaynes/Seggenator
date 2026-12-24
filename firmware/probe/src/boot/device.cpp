#include "boot/device.hpp"

namespace dseg::boot {

std::string_view Device::interface_name() const {
  switch (reason_) {
    case StayReason::Requested:
      return "Application (update asked for)";
    case StayReason::Button:
      return "Application (BOOT held down)";
    case StayReason::Missing:
      return "Application (there is none)";
    case StayReason::Damaged:
      return "Application (damaged)";
    case StayReason::Failing:
      return "Application (keeps failing)";
  }
  return "Application";
}

}  // namespace dseg::boot
