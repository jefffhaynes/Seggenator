#include "chip/backup_memory.hpp"

#include <utility>

#include "chip/peripheral.hpp"
#include "chip/register.hpp"

namespace dseg::chip {
namespace {

struct PowerControl {
  std::uint32_t others : 8;
  std::uint32_t backup_writable : 1;
  std::uint32_t others_9 : 23;
};

constexpr Register<PowerControl> kPowerControl{0x4000'7000};

/// The backup data registers hold 16 bits each, one per word, so a slot takes two: the low half
/// first.
class SlotRegisters {
 public:
  explicit constexpr SlotRegisters(BackupMemory::Slot slot)
      : low_{kFirst + (8U * std::to_underlying(slot))},
        high_{kFirst + (8U * std::to_underlying(slot)) + 4} {}

  [[nodiscard]] std::uint32_t read() const { return (high_.read() << 16) | (low_.read() & 0xFFFF); }
  void write(std::uint32_t value) const {
    low_.write(value & 0xFFFF);
    high_.write(value >> 16);
  }

 private:
  static constexpr std::uint32_t kFirst = 0x4000'6C04;

  RawRegister low_;
  RawRegister high_;
};

}  // namespace

BackupMemory::BackupMemory() {
  kPowerInterface.enable();
  kBackupInterface.enable();
  kPowerControl.modify([](PowerControl& control) { control.backup_writable = 1; });
}

BackupMemory::~BackupMemory() {
  kPowerControl.modify([](PowerControl& control) { control.backup_writable = 0; });
  kBackupInterface.disable();
  kPowerInterface.disable();
}

std::uint32_t BackupMemory::read(Slot slot) const { return SlotRegisters{slot}.read(); }

void BackupMemory::write(Slot slot, std::uint32_t value) { SlotRegisters{slot}.write(value); }

}  // namespace dseg::chip
