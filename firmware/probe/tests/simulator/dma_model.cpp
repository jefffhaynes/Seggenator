#include "simulator/dma_model.hpp"

#include <format>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

constexpr std::uint32_t kFlags = 0x00;
constexpr std::uint32_t kClearFlags = 0x04;
constexpr std::uint32_t kFirstChannel = 0x08;
constexpr std::uint32_t kStride = 0x14;

// A channel's configuration.
constexpr std::uint32_t kEnable = 1U << 0;
constexpr std::uint32_t kInterruptWhenCompleted = 1U << 1;
constexpr std::uint32_t kFromMemory = 1U << 4;
constexpr std::uint32_t kCircular = 1U << 5;
constexpr std::uint32_t kAdvanceMemory = 1U << 7;
/// The bits that this model knows. The others select other sizes and other interrupts.
constexpr std::uint32_t kPriority = 0b11U << 12;
constexpr std::uint32_t kKnown =
    kEnable | kInterruptWhenCompleted | kFromMemory | kCircular | kAdvanceMemory | kPriority;

// A channel's flags.
constexpr std::uint32_t kAny = 1U << 0;
constexpr std::uint32_t kCompleted = 1U << 1;
constexpr std::uint32_t kHalf = 1U << 2;

}  // namespace

std::uint32_t DmaModel::read(std::uint32_t offset, std::uint64_t /*now*/) {
  if (offset == kFlags) {
    return flags_;
  }
  if (offset >= kFirstChannel && offset < kFirstChannel + (kChannels * kStride)) {
    const Channel& channel = channels_.at((offset - kFirstChannel) / kStride);
    switch ((offset - kFirstChannel) % kStride) {
      case 0x00:
        return channel.configuration;
      case 0x04:
        return channel.count;
      default:
        break;
    }
  }
  throw Failure{std::format("read of DMA register {:#x}", offset)};
}

void DmaModel::write(std::uint32_t offset, std::uint32_t value, std::uint64_t /*now*/) {
  if (offset == kClearFlags) {
    flags_ &= ~value;
    return;
  }
  if (offset < kFirstChannel || offset >= kFirstChannel + (kChannels * kStride)) {
    throw Failure{std::format("write to DMA register {:#x}", offset)};
  }
  Channel& channel = channels_.at((offset - kFirstChannel) / kStride);
  const std::uint32_t field = (offset - kFirstChannel) % kStride;
  if (field == 0x00) {
    configure(channel, value);
    return;
  }
  if ((channel.configuration & kEnable) != 0) {
    throw Failure{"a DMA channel was set up while it was on"};
  }
  switch (field) {
    case 0x04:
      channel.count = value;
      break;
    case 0x08:
      channel.peripheral_address = value;
      break;
    case 0x0C:
      channel.memory_address = value;
      break;
    default:
      throw Failure{std::format("write to DMA register {:#x}", offset)};
  }
}

void DmaModel::reset() {
  channels_ = {};
  flags_ = 0;
}

void DmaModel::configure(Channel& channel, std::uint32_t value) {
  const bool starts = (value & kEnable) != 0 && (channel.configuration & kEnable) == 0;
  if (starts) {
    if ((value & ~kKnown) != 0 || (value & kAdvanceMemory) == 0) {
      throw Failure{std::format("a DMA channel was started with configuration {:#x}", value)};
    }
    if (channel.count == 0 || channel.count > 0xFFFF) {
      throw Failure{std::format("a DMA channel was started for {} bytes", channel.count)};
    }
    channel.position = 0;
    channel.length = channel.count;
  }
  channel.configuration = value;
}

bool DmaModel::store(unsigned channel, std::uint32_t source, std::uint8_t byte) {
  const Channel& to = channels_.at(channel - 1);
  if ((to.configuration & kEnable) == 0 || to.count == 0) {
    return false;
  }
  if ((to.configuration & kFromMemory) != 0 || to.peripheral_address != source) {
    throw Failure{"a DMA channel was set up for something else than the peripheral wired to it"};
  }
  memory_.store(to.memory_address + to.position, byte);
  advance(channel);
  return true;
}

bool DmaModel::has_byte(unsigned channel) const {
  const Channel& from = channels_.at(channel - 1);
  return (from.configuration & kEnable) != 0 && from.count > 0;
}

std::uint8_t DmaModel::fetch(unsigned channel, std::uint32_t destination) {
  const Channel& from = channels_.at(channel - 1);
  if ((from.configuration & kFromMemory) == 0 || from.peripheral_address != destination) {
    throw Failure{"a DMA channel was set up for something else than the peripheral wired to it"};
  }
  const std::uint8_t byte = memory_.load(from.memory_address + from.position);
  advance(channel);
  return byte;
}

void DmaModel::advance(unsigned number) {
  Channel& channel = channels_.at(number - 1);
  ++channel.position;
  --channel.count;
  std::uint32_t reached = 0;
  if (channel.count == channel.length / 2) {
    reached = kAny | kHalf;
  }
  if (channel.count == 0) {
    reached = kAny | kCompleted;
    if ((channel.configuration & kCircular) != 0) {
      channel.count = channel.length;
      channel.position = 0;
    }
  }
  flags_ |= reached << (4 * (number - 1));
}

bool DmaModel::interrupts(unsigned channel) const {
  return (channels_.at(channel - 1).configuration & kInterruptWhenCompleted) != 0 &&
         flag(channel, kCompleted);
}

bool DmaModel::flag(unsigned channel, std::uint32_t bit) const {
  return ((flags_ >> (4 * (channel - 1))) & bit) != 0;
}

}  // namespace dseg::simulator
