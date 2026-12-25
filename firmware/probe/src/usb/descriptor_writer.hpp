/// Writers for the descriptors that the application and the bootloader both have, and `Descriptor`,
/// which has the compiler run them.

#pragma once

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <span>
#include <string_view>
#include <utility>

#include "core/byte_io.hpp"
#include "usb/device_description.hpp"

namespace dseg::usb {

enum class DescriptorType : std::uint8_t {
  Device = 1,
  Configuration = 2,
  Interface = 4,
  Endpoint = 5,
  DeviceQualifier = 6,
  OtherSpeedConfiguration = 7,
  InterfaceAssociation = 11,
  BinaryObjectStore = 15,
  DeviceCapability = 16,
  DfuFunctional = 0x21,
  CdcFunctional = 0x24,
};

/// What a device or an interface says it can do.
struct ClassCode {
  std::uint8_t id;
  std::uint8_t subclass;
  std::uint8_t protocol;
};

/// Writes the descriptors that the USB standard and the DFU class define.
class StandardWriter : public core::ByteWriter {
 public:
  using ByteWriter::ByteWriter;

  /// Begins a descriptor.
  constexpr void begin(std::uint8_t length, DescriptorType type) {
    u8(length);
    u8(std::to_underlying(type));
  }

  constexpr void class_code(const ClassCode& value) {
    u8(value.id);
    u8(value.subclass);
    u8(value.protocol);
  }

  static constexpr std::uint8_t kDeviceLength = 18;
  constexpr void device(const ClassCode& code, std::uint16_t vendor, std::uint16_t product) {
    begin(kDeviceLength, DescriptorType::Device);
    u16(kUsbVersion);
    class_code(code);
    u8(kControlPacketSize);
    u16(vendor);
    u16(product);
    u16(0x0100);  // Device release.
    u8(std::to_underlying(CommonName::Manufacturer));
    u8(std::to_underlying(CommonName::Product));
    u8(std::to_underlying(CommonName::SerialNumber));
    u8(1);  // Configurations.
  }

  static constexpr std::uint8_t kDeviceQualifierLength = 10;
  constexpr void device_qualifier(const ClassCode& code) {
    begin(kDeviceQualifierLength, DescriptorType::DeviceQualifier);
    u16(kUsbVersion);
    class_code(code);
    u8(kControlPacketSize);
    u8(1);  // Configurations.
    u8(0);
  }

  struct ConfigurationFields {
    /// `Configuration` or `OtherSpeedConfiguration`.
    DescriptorType type;
    /// With all the descriptors that follow.
    std::uint16_t total_length;
    std::uint8_t interfaces;
    std::uint16_t milliamps;
  };
  static constexpr std::uint8_t kConfigurationLength = 9;
  constexpr void configuration(const ConfigurationFields& fields) {
    constexpr std::uint8_t kBusPowered = 0x80;
    constexpr std::uint8_t kMilliampsPerUnit = 2;
    begin(kConfigurationLength, fields.type);
    u16(fields.total_length);
    u8(fields.interfaces);
    u8(1);  // This configuration's number.
    u8(0);  // Name.
    u8(kBusPowered);
    u8(static_cast<std::uint8_t>(fields.milliamps / kMilliampsPerUnit));
  }

  struct InterfaceFields {
    std::uint8_t number;
    std::uint8_t endpoints;
    ClassCode code;
    /// The number of its name.
    std::uint8_t name;
  };
  static constexpr std::uint8_t kInterfaceLength = 9;
  constexpr void interface(const InterfaceFields& fields) {
    begin(kInterfaceLength, DescriptorType::Interface);
    u8(fields.number);
    u8(0);  // Alternate setting.
    u8(fields.endpoints);
    class_code(fields.code);
    u8(fields.name);
  }

  // What `dfu_functional` can say about a device.
  static constexpr std::uint8_t kCanDownload = 1U << 0;
  /// It answers the host after the update, too, instead of leaving the bus.
  static constexpr std::uint8_t kManifestationTolerant = 1U << 2;
  /// It goes into DFU mode by itself, without waiting for the host to reset the bus.
  static constexpr std::uint8_t kWillDetach = 1U << 3;

  static constexpr std::uint8_t kDfuFunctionalLength = 9;
  constexpr void dfu_functional(std::uint8_t attributes, std::uint16_t transfer_size) {
    begin(kDfuFunctionalLength, DescriptorType::DfuFunctional);
    u8(attributes);
    u16(1'000);  // Detach timeout, in milliseconds.
    u16(transfer_size);
    u16(0x0110);  // DFU 1.1.
  }

  static constexpr std::uint8_t kObjectStoreHeaderLength = 5;
  static constexpr std::uint8_t kMicrosoftCapabilityLength = 28;
  static constexpr std::uint8_t kObjectStoreLength =
      kObjectStoreHeaderLength + kMicrosoftCapabilityLength;
  /// Says that the device has Microsoft OS 2.0 descriptors, `set_length` bytes of them.
  constexpr void object_store(std::uint16_t set_length) {
    constexpr std::uint8_t kPlatformCapability = 5;
    /// {D8DD60DF-4589-4CC7-9CD2-659D9E648A9F}
    constexpr std::array<std::uint8_t, 16> kMicrosoftPlatform{
        0xDF, 0x60, 0xDD, 0xD8, 0x89, 0x45, 0xC7, 0x4C,
        0x9C, 0xD2, 0x65, 0x9D, 0x9E, 0x64, 0x8A, 0x9F,
    };
    begin(kObjectStoreHeaderLength, DescriptorType::BinaryObjectStore);
    u16(kObjectStoreLength);
    u8(1);  // Capabilities.

    begin(kMicrosoftCapabilityLength, DescriptorType::DeviceCapability);
    u8(kPlatformCapability);
    u8(0);
    bytes(kMicrosoftPlatform);
    u32(kWindowsVersion);
    u16(set_length);
    u8(DeviceDescription::kMicrosoftRequest);
    u8(0);  // No other set of descriptors to switch to.
  }

  /// Windows 8.1, the first version that reads Microsoft OS 2.0 descriptors.
  static constexpr std::uint32_t kWindowsVersion = 0x0603'0000;

 private:
  /// USB 2.1: the version that introduced the binary object store.
  static constexpr std::uint16_t kUsbVersion = 0x0210;
  static constexpr std::uint8_t kControlPacketSize = 64;
};

/// Writes Microsoft OS 2.0 descriptors. With them, Windows binds its own WinUSB driver to an
/// interface that has no driver there otherwise, and nobody has to install one.
///
/// They are a set. In a device with one function, `winusb` follows its header and counts for the
/// device. In one with several, the set holds a configuration, and that one a part for each
/// function.
class MicrosoftWriter : public core::ByteWriter {
  static constexpr std::string_view kPropertyName = "DeviceInterfaceGUIDs";
  static constexpr std::size_t kGuidLength = 38;
  static constexpr std::uint16_t kCompatibleIdLength = 20;
  static constexpr std::uint16_t kPropertyNameLength = 2 * (kPropertyName.size() + 1);
  /// A list of one string: the string's own terminator, then the list's.
  static constexpr std::uint16_t kPropertyDataLength = 2 * (kGuidLength + 2);
  static constexpr std::uint16_t kPropertyLength = 10 + kPropertyNameLength + kPropertyDataLength;

 public:
  using ByteWriter::ByteWriter;

  static constexpr std::uint16_t kSetLength = 10;
  constexpr void set(std::uint16_t total_length) {
    begin(kSetLength, Type::Set);
    u32(StandardWriter::kWindowsVersion);
    u16(total_length);
  }

  static constexpr std::uint16_t kConfigurationLength = 8;
  constexpr void configuration(std::uint16_t total_length) {
    begin(kConfigurationLength, Type::Configuration);
    u8(0);  // The configuration's index.
    u8(0);
    u16(total_length);
  }

  static constexpr std::uint16_t kFunctionLength = 8;
  constexpr void function(std::uint8_t first_interface, std::uint16_t total_length) {
    begin(kFunctionLength, Type::Function);
    u8(first_interface);
    u8(0);
    u16(total_length);
  }

  static constexpr std::uint16_t kWinUsbLength = kCompatibleIdLength + kPropertyLength;
  /// Asks for WinUSB, and for `guid` as the name programs find it by.
  constexpr void winusb(std::string_view guid) {
    constexpr std::string_view kCompatibleId = "WINUSB";
    constexpr std::size_t kIdFieldLength = 16;  // Compatible ID and sub-compatible ID.
    constexpr std::uint16_t kStringList = 7;    // REG_MULTI_SZ

    begin(kCompatibleIdLength, Type::CompatibleId);
    text(kCompatibleId);
    reserve(kIdFieldLength - kCompatibleId.size());

    begin(kPropertyLength, Type::RegistryProperty);
    u16(kStringList);
    u16(kPropertyNameLength);
    utf16(kPropertyName);
    u16(kPropertyDataLength);
    utf16(guid);
    u16(0);
  }

 private:
  enum class Type : std::uint16_t {
    Set = 0,
    Configuration = 1,
    Function = 2,
    CompatibleId = 3,
    RegistryProperty = 4,
  };

  constexpr void begin(std::uint16_t length, Type type) {
    u16(length);
    u16(std::to_underlying(type));
  }

  constexpr void utf16(std::string_view characters) {
    for (const char character : characters) {
      u16(static_cast<std::uint8_t>(character));
    }
    u16(0);
  }
};

/// Descriptors of `kSize` bytes in a row, written by the compiler. The build fails if `write` fills
/// in more or fewer.
template <typename Writer, std::size_t kSize>
class Descriptor {
 public:
  template <typename Write>
  explicit consteval Descriptor(Write write) {
    Writer out{bytes_};
    write(out);
    if (!out.ok() || out.space() != 0) {
      std::unreachable();
    }
  }

  [[nodiscard]] constexpr std::span<const std::uint8_t> bytes() const { return bytes_; }

 private:
  std::array<std::uint8_t, kSize> bytes_{};
};

}  // namespace dseg::usb
