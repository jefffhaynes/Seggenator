/// Direct memory access: moving bytes between a peripheral and memory without the program.

#pragma once

#include <cstddef>
#include <cstdint>
#include <span>

#include "chip/interrupt.hpp"
#include "chip/peripheral.hpp"
#include "chip/register.hpp"

namespace dseg::chip {

/// What the firmware uses DMA for. Which channel that takes is wired up in the chip.
enum class DmaUse : std::uint8_t { Usart1Receive, Uart4Receive, Uart4Send, Count };

/// One channel of a DMA controller.
class DmaChannel {
 public:
  /// `number` counts from 1, as the manual does.
  constexpr DmaChannel(DmaUse use, Peripheral controller, std::uint32_t base, std::uint8_t number,
                       Interrupt interrupt)
      : use_{use},
        controller_{controller},
        interrupt_{interrupt},
        completed_flag_{kCompletedFlag << (4U * (number - 1U))},
        flags_{base},
        clear_flags_{base + 0x04},
        configuration_{base + 0x08 + (kStride * (number - 1U))},
        count_{base + 0x0C + (kStride * (number - 1U))},
        peripheral_address_{base + 0x10 + (kStride * (number - 1U))},
        memory_address_{base + 0x14 + (kStride * (number - 1U))} {}

  /// The most bytes that a transfer or a ring can have.
  static constexpr std::size_t kMaxLength = 0xFFFF;

  /// Stores every byte that arrives in the register at `source`, starting over at the front of
  /// `ring` when it is full. `ring` has to stay alive until `stop`.
  void fill_ring(std::uint32_t source, std::span<std::uint8_t> ring) const;

  /// Bytes stored in a ring of `ring_size` bytes since `fill_ring`. Wraps at 32 bits.
  [[nodiscard]] std::uint32_t stored(std::size_t ring_size) const;

  /// Counts a filled ring. The channel's interrupt calls this at the end of each lap: how much has
  /// been stored does not follow from the channel's position, which may have gone round more than
  /// once since somebody looked.
  void handle_interrupt() const;

  /// Writes `data`, byte by byte, to the register at `destination`. `data` has to stay as it is
  /// until `remaining` is 0.
  void send(std::span<const std::uint8_t> data, std::uint32_t destination) const;

  [[nodiscard]] constexpr Interrupt interrupt() const { return interrupt_; }

  /// Stops at once. `remaining` keeps its value.
  void stop() const;

  /// Bytes to go until the end of the transfer or of the ring.
  [[nodiscard]] std::size_t remaining() const { return count_.read() & kMaxLength; }

 private:
  static constexpr std::uint32_t kStride = 0x14;
  static constexpr std::uint32_t kCompletedFlag = 0b0010;

  struct Configuration {
    std::uint32_t enable : 1;
    std::uint32_t interrupt_when_completed : 1;
    std::uint32_t interrupt_at_half : 1;
    std::uint32_t interrupt_on_error : 1;
    std::uint32_t from_memory : 1;
    std::uint32_t circular : 1;
    std::uint32_t advance_peripheral_address : 1;
    std::uint32_t advance_memory_address : 1;
    std::uint32_t peripheral_size : 2;
    std::uint32_t memory_size : 2;
    std::uint32_t priority : 2;
    std::uint32_t memory_to_memory : 1;
    std::uint32_t reserved_15 : 17;
  };

  /// Everything but the direction: a stopped channel that moves single bytes.
  static constexpr Configuration kStopped{
      .enable = 0,
      .interrupt_when_completed = 0,
      .interrupt_at_half = 0,
      .interrupt_on_error = 0,
      .from_memory = 0,
      .circular = 0,
      .advance_peripheral_address = 0,
      .advance_memory_address = 1,
      .peripheral_size = 0,
      .memory_size = 0,
      .priority = 0,
      .memory_to_memory = 0,
      .reserved_15 = 0,
  };

  void start(Configuration configuration, std::uint32_t peripheral, std::uint32_t memory,
             std::size_t length) const;
  [[nodiscard]] bool completed() const { return (flags_.read() & completed_flag_) != 0; }

  DmaUse use_;
  Peripheral controller_;
  Interrupt interrupt_;
  std::uint32_t completed_flag_;
  RawRegister flags_;
  RawRegister clear_flags_;
  Register<Configuration> configuration_;
  RawRegister count_;
  RawRegister peripheral_address_;
  RawRegister memory_address_;
};

inline constexpr DmaChannel kUsart1ReceiveDma{DmaUse::Usart1Receive, kDma1, 0x4002'0000, 5,
                                              Interrupt{31}};
inline constexpr DmaChannel kUart4ReceiveDma{DmaUse::Uart4Receive, kDma2, 0x4002'0400, 3,
                                             Interrupt{74}};
inline constexpr DmaChannel kUart4SendDma{DmaUse::Uart4Send, kDma2, 0x4002'0400, 5, Interrupt{76}};

}  // namespace dseg::chip
