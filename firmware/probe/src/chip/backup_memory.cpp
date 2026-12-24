#include "chip/backup_memory.hpp"

#include <utility>

#include "chip/peripheral.hpp"
#include "chip/register.hpp"

namespace dseg::chip {
namespace {

constexpr RawRegister kPowerControl{0x4000'7000};
constexpr std::uint32_t kBackupWritable = 1U << 8;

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

void BackupMemory::open() {
  kPowerInterface.enable();
  kBackupInterface.enable();
  kPowerControl.write(kPowerControl.read() | kBackupWritable);
}

void BackupMemory::close() {
  kPowerControl.write(kPowerControl.read() & ~kBackupWritable);
  kBackupInterface.disable();
  kPowerInterface.disable();
}

std::uint32_t BackupMemory::read(Slot slot) { return SlotRegisters{slot}.read(); }

void BackupMemory::write(Slot slot, std::uint32_t value) { SlotRegisters{slot}.write(value); }

}  // namespace dseg::chip
