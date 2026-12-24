#pragma once

#include <cstddef>

namespace dseg::core {

/// The largest packet between the host and the probe: what a bulk endpoint carries at high speed.
inline constexpr std::size_t kLargestPacket = 512;

}  // namespace dseg::core
