#pragma once

#include <cstdint>
#include <functional>
#include <optional>
#include <span>
#include <string>
#include <vector>

namespace dseg::simulator {

/// A USB host with the bootloader plugged into it: the other side of TinyUSB's interface for
/// device controllers. It knows only control transfers, which is all that DFU needs.
class UsbHost {
 public:
  struct Request {
    std::uint8_t type;
    std::uint8_t request;
    std::uint16_t value;
    std::uint16_t index;
  };

  /// `run_device` is one pass of the device's main loop.
  explicit UsbHost(std::function<void()> run_device);
  ~UsbHost();
  UsbHost(const UsbHost&) = delete;
  UsbHost& operator=(const UsbHost&) = delete;

  /// Resets the bus, which is also how a device notices that it has been plugged in.
  void reset_bus();
  /// Gives the device an address and turns its only configuration on.
  [[nodiscard]] bool configure();

  /// Reads up to `length` bytes, or gets nothing if the device refuses the request.
  [[nodiscard]] std::optional<std::vector<std::uint8_t>> read(const Request& request,
                                                              std::uint16_t length);
  /// Returns whether the device accepted the request.
  [[nodiscard]] bool write(const Request& request, std::span<const std::uint8_t> data = {});

  /// Reads a descriptor by type and index.
  [[nodiscard]] std::optional<std::vector<std::uint8_t>> descriptor(std::uint8_t type,
                                                                    std::uint8_t index = 0);
  /// Reads a string descriptor's text.
  [[nodiscard]] std::string string(std::uint8_t index);

 private:
  /// Sends the setup packet and carries the transfer through to its end.
  bool transfer(const Request& request, std::uint16_t length, std::span<const std::uint8_t> out,
                std::vector<std::uint8_t>& in);

  std::function<void()> run_device_;
};

}  // namespace dseg::simulator
