#include "chip/fault_log.hpp"

#include <utility>

#include "chip/backup_memory.hpp"

namespace dseg::chip {
namespace {

using Slot = BackupMemory::Slot;

/// Marks the kind as written by `FaultLog`: after a power cycle the slots hold anything.
constexpr std::uint32_t kSignature = 0xFA17'0000;
constexpr std::uint32_t kSignatureMask = 0xFFFF'0000;

}  // namespace

void FaultLog::record_and_restart(const Fault& fault) {
  BackupMemory::open();
  BackupMemory::write(Slot::FaultAddress, fault.address);
  BackupMemory::write(Slot::FaultDetail, fault.detail);
  BackupMemory::write(Slot::FaultKind, kSignature | std::to_underlying(fault.kind));
  Reset::restart_chip();
}

StartReport FaultLog::take() {
  BackupMemory::open();
  StartReport report{.cause = Reset::take_cause(), .fault = {}};
  const std::uint32_t kind = BackupMemory::read(Slot::FaultKind);
  if ((kind & kSignatureMask) == kSignature) {
    report.fault = {
        .kind = static_cast<FaultKind>(kind & 0xFF),
        .address = BackupMemory::read(Slot::FaultAddress),
        .detail = BackupMemory::read(Slot::FaultDetail),
    };
  }
  BackupMemory::write(Slot::FaultKind, 0);
  return report;
}

}  // namespace dseg::chip
