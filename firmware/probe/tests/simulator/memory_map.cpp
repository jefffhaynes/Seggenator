#include "simulator/memory_map.hpp"

#include <algorithm>
#include <format>

#include "simulator/failure.hpp"

namespace dseg::simulator {

std::uint32_t MemoryMap::address_of(std::span<const std::uint8_t> memory) {
  const std::uint32_t index = find_or_add(memory);
  regions_[index].readable = memory;
  return kFirstAddress + (index * kSpacing);
}

std::uint32_t MemoryMap::writable_address_of(std::span<std::uint8_t> memory) {
  const std::uint32_t index = find_or_add(memory);
  regions_[index].writable = memory;
  return kFirstAddress + (index * kSpacing);
}

std::uint8_t MemoryMap::load(std::uint32_t address) const {
  const std::uint32_t offset = address - kFirstAddress;
  const std::size_t index = offset / kSpacing;
  if (index >= regions_.size() || offset % kSpacing >= regions_[index].readable.size()) {
    throw Failure{std::format("DMA read from {:#010x}, which it was not given", address)};
  }
  return regions_[index].readable[offset % kSpacing];
}

void MemoryMap::store(std::uint32_t address, std::uint8_t byte) {
  const std::uint32_t offset = address - kFirstAddress;
  const std::size_t index = offset / kSpacing;
  if (index >= regions_.size() || offset % kSpacing >= regions_[index].writable.size()) {
    throw Failure{std::format("DMA wrote to {:#010x}, which it was not given", address)};
  }
  regions_[index].writable[offset % kSpacing] = byte;
}

std::uint32_t MemoryMap::find_or_add(std::span<const std::uint8_t> memory) {
  const auto starts_there = [&](const Region& region) {
    return region.readable.data() == memory.data() || region.writable.data() == memory.data();
  };
  const auto found = std::ranges::find_if(regions_, starts_there);
  const auto index = static_cast<std::uint32_t>(found - regions_.begin());
  if (found == regions_.end()) {
    regions_.push_back({});
  }
  return index;
}

}  // namespace dseg::simulator
