#include "boot/descriptors.hpp"

#include <algorithm>
#include <array>
#include <string_view>
#include <utility>

#include "board/identity.hpp"
#include "core/byte_io.hpp"

namespace dseg::boot {
namespace {

using board::Identity;
using core::ByteWriter;

enum class Type : std::uint8_t {
  Device = 1,
  Configuration = 2,
  Interface = 4,
  DeviceQualifier = 6,
  BinaryObjectStore = 15,
  DeviceCapability = 16,
  DfuFunctional = 0x21,
};

/// Descriptors of `kSize` bytes in a row, written by the compiler. The build fails if `write` fills
/// in more or fewer.
template <std::size_t kSize>
class Descriptor {
 public:
  template <typename Write>
  explicit consteval Descriptor(Write write) {
    ByteWriter out{bytes_};
    write(out);
    if (!out.ok() || out.space() != 0) {
      std::unreachable();
    }
  }

  [[nodiscard]] constexpr std::span<const std::uint8_t> bytes() const { return bytes_; }

  /// Begins a descriptor with its length and type.
  static constexpr void begin(ByteWriter& out, std::uint8_t length, Type type) {
    out.u8(length);
    out.u8(std::to_underlying(type));
  }

 private:
  std::array<std::uint8_t, kSize> bytes_{};
};

/// USB 2.1: the version that introduced the binary object store.
constexpr std::uint16_t kUsbVersion = 0x0210;
constexpr std::uint8_t kControlPacketSize = 64;

constexpr Descriptor<18> kDevice{[](ByteWriter& out) {
  Descriptor<18>::begin(out, 18, Type::Device);
  out.u16(kUsbVersion);
  out.u8(0);  // Class, subclass and protocol: the interface has them.
  out.u8(0);
  out.u8(0);
  out.u8(kControlPacketSize);
  out.u16(Identity::kVendorId);
  out.u16(Identity::kBootloaderProductId);
  out.u16(0x0100);  // Device release.
  out.u8(std::to_underlying(String::Manufacturer));
  out.u8(std::to_underlying(String::Product));
  out.u8(std::to_underlying(String::SerialNumber));
  out.u8(1);  // Configurations.
}};

constexpr Descriptor<10> kDeviceQualifier{[](ByteWriter& out) {
  Descriptor<10>::begin(out, 10, Type::DeviceQualifier);
  out.u16(kUsbVersion);
  out.u8(0);
  out.u8(0);
  out.u8(0);
  out.u8(kControlPacketSize);
  out.u8(1);  // Configurations.
  out.u8(0);
}};

constexpr std::uint8_t kConfigurationLength = 9;
constexpr std::uint8_t kInterfaceLength = 9;
constexpr std::uint8_t kDfuLength = 9;
constexpr std::uint16_t kTotalLength = kConfigurationLength + kInterfaceLength + kDfuLength;

constexpr Descriptor<kTotalLength> kConfiguration{[](ByteWriter& out) {
  using Part = Descriptor<kTotalLength>;
  constexpr std::uint8_t kBusPowered = 0x80;
  constexpr std::uint8_t kMilliampsPerUnit = 2;
  Part::begin(out, kConfigurationLength, Type::Configuration);
  out.u16(kTotalLength);
  out.u8(1);  // Interfaces.
  out.u8(1);  // This configuration's number.
  out.u8(0);  // Name.
  out.u8(kBusPowered);
  out.u8(100 / kMilliampsPerUnit);

  constexpr std::uint8_t kApplicationSpecific = 0xFE;
  constexpr std::uint8_t kFirmwareUpgrade = 0x01;
  constexpr std::uint8_t kDfuMode = 0x02;
  Part::begin(out, kInterfaceLength, Type::Interface);
  out.u8(0);  // Number.
  out.u8(0);  // Alternate setting.
  out.u8(0);  // Endpoints.
  out.u8(kApplicationSpecific);
  out.u8(kFirmwareUpgrade);
  out.u8(kDfuMode);
  out.u8(std::to_underlying(String::Application));

  constexpr std::uint8_t kCanDownload = 1U << 0;
  /// The host can ask how the update went, before the probe restarts by itself.
  constexpr std::uint8_t kManifestationTolerant = 1U << 2;
  Part::begin(out, kDfuLength, Type::DfuFunctional);
  out.u8(kCanDownload | kManifestationTolerant);
  out.u16(1'000);  // Detach timeout, in milliseconds.
  out.u16(Descriptors::kBlockSize);
  out.u16(0x0110);  // DFU 1.1.
}};

// Microsoft OS 2.0 descriptors, for the whole device.
constexpr std::string_view kCompatibleId = "WINUSB";
constexpr std::string_view kPropertyName = "DeviceInterfaceGUIDs";
/// The name that programs find the bootloader by.
constexpr std::string_view kGuid = "{9FD7E0D7-91D8-4CBE-BBD3-B4A642DA2B0B}";

/// Windows 8.1, the first version that reads these descriptors.
constexpr std::uint32_t kWindowsVersion = 0x0603'0000;

constexpr std::uint16_t kSetHeaderLength = 10;
constexpr std::uint16_t kCompatibleIdLength = 20;
constexpr std::uint16_t kPropertyNameLength = 2 * (kPropertyName.size() + 1);
/// A list of one string: the string's own terminator, then the list's.
constexpr std::uint16_t kPropertyDataLength = 2 * (kGuid.size() + 2);
constexpr std::uint16_t kPropertyLength = 10 + kPropertyNameLength + kPropertyDataLength;
constexpr std::uint16_t kMicrosoftLength = kSetHeaderLength + kCompatibleIdLength + kPropertyLength;

constexpr Descriptor<kMicrosoftLength> kMicrosoft{[](ByteWriter& out) {
  constexpr std::uint16_t kSetHeader = 0;
  constexpr std::uint16_t kCompatibleIdFeature = 3;
  constexpr std::uint16_t kPropertyFeature = 4;
  constexpr std::uint16_t kStringList = 7;  // REG_MULTI_SZ
  constexpr auto kUtf16 = [](ByteWriter& text_out, std::string_view text) {
    for (const char character : text) {
      text_out.u16(static_cast<std::uint8_t>(character));
    }
    text_out.u16(0);
  };

  out.u16(kSetHeaderLength);
  out.u16(kSetHeader);
  out.u32(kWindowsVersion);
  out.u16(kMicrosoftLength);

  out.u16(kCompatibleIdLength);
  out.u16(kCompatibleIdFeature);
  std::ranges::copy(kCompatibleId, out.reserve(16).begin());

  out.u16(kPropertyLength);
  out.u16(kPropertyFeature);
  out.u16(kStringList);
  out.u16(kPropertyNameLength);
  kUtf16(out, kPropertyName);
  out.u16(kPropertyDataLength);
  kUtf16(out, kGuid);
  out.u16(0);
}};

constexpr std::uint8_t kObjectStoreLength = 5;
constexpr std::uint8_t kCapabilityLength = 28;
constexpr std::uint16_t kObjectStoreTotal = kObjectStoreLength + kCapabilityLength;

constexpr Descriptor<kObjectStoreTotal> kObjectStore{[](ByteWriter& out) {
  using Part = Descriptor<kObjectStoreTotal>;
  constexpr std::uint8_t kPlatformCapability = 5;
  /// {D8DD60DF-4589-4CC7-9CD2-659D9E648A9F}: Microsoft OS 2.0 descriptors.
  constexpr std::array<std::uint8_t, 16> kMicrosoftPlatform{
      0xDF, 0x60, 0xDD, 0xD8, 0x89, 0x45, 0xC7, 0x4C,
      0x9C, 0xD2, 0x65, 0x9D, 0x9E, 0x64, 0x8A, 0x9F,
  };
  Part::begin(out, kObjectStoreLength, Type::BinaryObjectStore);
  out.u16(kObjectStoreTotal);
  out.u8(1);  // Capabilities.

  Part::begin(out, kCapabilityLength, Type::DeviceCapability);
  out.u8(kPlatformCapability);
  out.u8(0);
  std::ranges::copy(kMicrosoftPlatform, out.reserve(kMicrosoftPlatform.size()).begin());
  out.u32(kWindowsVersion);
  out.u16(kMicrosoftLength);
  out.u8(Descriptors::kMicrosoftRequest);
  out.u8(0);  // No other set of descriptors to switch to.
}};

}  // namespace

std::span<const std::uint8_t> Descriptors::device() { return kDevice.bytes(); }

std::span<const std::uint8_t> Descriptors::device_qualifier() { return kDeviceQualifier.bytes(); }

std::span<const std::uint8_t> Descriptors::configuration() { return kConfiguration.bytes(); }

std::span<const std::uint8_t> Descriptors::binary_object_store() { return kObjectStore.bytes(); }

std::span<const std::uint8_t> Descriptors::microsoft_os() { return kMicrosoft.bytes(); }

}  // namespace dseg::boot
