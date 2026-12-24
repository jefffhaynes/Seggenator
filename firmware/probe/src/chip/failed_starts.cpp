#include "chip/failed_starts.hpp"

#include "chip/backup_memory.hpp"

namespace dseg::chip {
namespace {

using Slot = BackupMemory::Slot;

/// Marks a count as ours: after a power cycle the slot holds anything.
constexpr std::uint32_t kSignature = 0xFA15'0000;
constexpr std::uint32_t kSignatureMask = 0xFFFF'0000;

}  // namespace

std::uint32_t FailedStarts::add() {
  const std::uint32_t slot = BackupMemory::read(Slot::FailedStarts);
  const std::uint32_t before = (slot & kSignatureMask) == kSignature ? slot & ~kSignatureMask : 0;
  // It stays put at the top, where one more would run into the signature.
  const std::uint32_t count = before == ~kSignatureMask ? before : before + 1;
  BackupMemory::write(Slot::FailedStarts, kSignature | count);
  return count;
}

void FailedStarts::clear() { BackupMemory::write(Slot::FailedStarts, kSignature); }

}  // namespace dseg::chip
