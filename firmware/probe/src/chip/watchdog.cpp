#include "chip/watchdog.hpp"

#include <cstdint>

#include "chip/register.hpp"

namespace dseg::chip {
namespace {

constexpr RawRegister kKey{0x4000'3000};
constexpr RawRegister kPrescaler{0x4000'3004};
constexpr RawRegister kReload{0x4000'3008};

constexpr std::uint32_t kKeyUnlock = 0x5555;
constexpr std::uint32_t kKeyFeed = 0xAAAA;
constexpr std::uint32_t kKeyStart = 0xCCCC;

constexpr std::uint32_t kDivideBy32 = 3;
constexpr std::uint32_t kNominalHz = 40'000 / 32;
constexpr std::uint32_t kTicks = 2 * kNominalHz;

}  // namespace

void Watchdog::start() {
  kKey.write(kKeyUnlock);
  kPrescaler.write(kDivideBy32);
  kReload.write(kTicks - 1);
  kKey.write(kKeyFeed);
  kKey.write(kKeyStart);
}

void Watchdog::feed() { kKey.write(kKeyFeed); }

}  // namespace dseg::chip
