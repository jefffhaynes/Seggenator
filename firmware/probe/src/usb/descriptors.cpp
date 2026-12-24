#include "usb/descriptors.hpp"

#include <algorithm>
#include <array>
#include <string_view>
#include <utility>

#include "board/identity.hpp"
#include "core/byte_io.hpp"

namespace dseg::usb {
namespace {

using board::Identity;
using core::ByteWriter;

enum class Type : std::uint8_t {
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

struct Class {
  std::uint8_t id;
  std::uint8_t subclass;
  std::uint8_t protocol;
};

/// "Look at the interfaces." Windows treats the probe as several functions because of it.
constexpr Class kComposite{.id = 0xEF, .subclass = 0x02, .protocol = 0x01};
constexpr Class kVendor{.id = 0xFF, .subclass = 0x00, .protocol = 0x00};
/// A modem controlled by AT commands, though nothing here understands any: the class that serial
/// ports use.
constexpr Class kSerialControl{.id = 0x02, .subclass = 0x02, .protocol = 0x00};
constexpr Class kSerialData{.id = 0x0A, .subclass = 0x00, .protocol = 0x00};
constexpr Class kDfuRuntime{.id = 0xFE, .subclass = 0x01, .protocol = 0x01};

/// Writes the descriptors that the USB standard and the DFU class define.
class StandardWriter : public ByteWriter {
 public:
  using ByteWriter::ByteWriter;

  static constexpr std::uint8_t kDeviceLength = 18;
  constexpr void device() {
    u8(kDeviceLength);
    type(Type::Device);
    u16(kUsbVersion);
    function(kComposite);
    u8(kControlPacketSize);
    u16(Identity::kVendorId);
    u16(Identity::kProductId);
    u16(0x0100);  // Device release.
    u8(std::to_underlying(String::Manufacturer));
    u8(std::to_underlying(String::Product));
    u8(std::to_underlying(String::SerialNumber));
    u8(1);  // Configurations.
  }

  static constexpr std::uint8_t kDeviceQualifierLength = 10;
  constexpr void device_qualifier() {
    u8(kDeviceQualifierLength);
    type(Type::DeviceQualifier);
    u16(kUsbVersion);
    function(kComposite);
    u8(kControlPacketSize);
    u8(1);  // Configurations.
    u8(0);
  }

  static constexpr std::uint8_t kConfigurationLength = 9;
  constexpr void configuration(Type kind, std::uint16_t total_length) {
    constexpr std::uint8_t kBusPowered = 0x80;
    constexpr std::uint8_t kMilliampsPerUnit = 2;
    // The probe takes up to 200 mA, and a target that it powers another 300 mA.
    constexpr std::uint16_t kMilliamps = 500;
    u8(kConfigurationLength);
    type(kind);
    u16(total_length);
    u8(std::to_underlying(Interface::Count));
    u8(1);  // This configuration's number.
    u8(0);  // Name.
    u8(kBusPowered);
    u8(kMilliamps / kMilliampsPerUnit);
  }

  static constexpr std::uint8_t kInterfaceLength = 9;
  constexpr void interface(Interface number, std::uint8_t endpoints, const Class& code,
                           String name) {
    u8(kInterfaceLength);
    type(Type::Interface);
    u8(std::to_underlying(number));
    u8(0);  // Alternate setting.
    u8(endpoints);
    function(code);
    u8(std::to_underlying(name));
  }

  static constexpr std::uint8_t kEndpointLength = 7;
  constexpr void bulk_endpoint(Endpoint address, Speed speed) {
    constexpr std::uint8_t kBulk = 2;
    u8(kEndpointLength);
    type(Type::Endpoint);
    u8(std::to_underlying(address));
    u8(kBulk);
    u16(Descriptors::bulk_packet_size(speed));
    u8(0);  // Polling interval; bulk endpoints have none.
  }

  /// CMSIS-DAP v2 asks for the endpoints in this order.
  static constexpr std::size_t kCmsisDapLength = kInterfaceLength + (3 * kEndpointLength);
  constexpr void cmsis_dap(Speed speed) {
    interface(Interface::CmsisDap, 3, kVendor, String::CmsisDap);
    bulk_endpoint(Endpoint::DapRequest, speed);
    bulk_endpoint(Endpoint::DapAnswer, speed);
    bulk_endpoint(Endpoint::DapTrace, speed);
  }

  static constexpr std::size_t kNativeLength = kInterfaceLength + (2 * kEndpointLength);
  constexpr void native(Speed speed) {
    interface(Interface::Native, 2, kVendor, String::Native);
    bulk_endpoint(Endpoint::NativeRequest, speed);
    bulk_endpoint(Endpoint::NativeAnswer, speed);
  }

  /// Tells the host that the two interfaces after it are one function.
  static constexpr std::uint8_t kAssociationLength = 8;
  constexpr void serial_association() {
    u8(kAssociationLength);
    type(Type::InterfaceAssociation);
    u8(std::to_underlying(Interface::SerialControl));
    u8(2);  // Interfaces.
    function(kSerialControl);
    u8(std::to_underlying(String::Serial));
  }

  static constexpr std::size_t kSerialFunctionalLength = 5 + 5 + 4 + 5;
  static constexpr std::size_t kSerialLength = (std::size_t{2} * kInterfaceLength) +
                                               kSerialFunctionalLength +
                                               (std::size_t{3} * kEndpointLength);
  constexpr void serial(Speed speed) {
    interface(Interface::SerialControl, 1, kSerialControl, String::Serial);
    serial_functional();
    interrupt_endpoint(Endpoint::SerialNotification);
    interface(Interface::SerialData, 2, kSerialData, String::Serial);
    bulk_endpoint(Endpoint::SerialFromHost, speed);
    bulk_endpoint(Endpoint::SerialToHost, speed);
  }

  static constexpr std::uint8_t kDfuFunctionalLength = 9;
  static constexpr std::size_t kDfuRuntimeLength = kInterfaceLength + kDfuFunctionalLength;
  constexpr void dfu_runtime() {
    // The probe detaches by itself. Leaving that to a bus reset from the host does not work on
    // Windows, where libusb cannot reset the bus and reports success all the same.
    constexpr std::uint8_t kCanDownload = 1U << 0;
    constexpr std::uint8_t kWillDetach = 1U << 3;
    interface(Interface::DfuRuntime, 0, kDfuRuntime, String::Dfu);
    u8(kDfuFunctionalLength);
    type(Type::DfuFunctional);
    u8(kCanDownload | kWillDetach);
    u16(1'000);   // Detach timeout, in milliseconds.
    u16(64);      // Transfer size, which only the bootloader uses.
    u16(0x0110);  // DFU 1.1.
  }

  static constexpr std::uint8_t kObjectStoreLength = 5;
  constexpr void object_store(std::uint16_t total_length, std::uint8_t capabilities) {
    u8(kObjectStoreLength);
    type(Type::BinaryObjectStore);
    u16(total_length);
    u8(capabilities);
  }

  /// Says that the device has Microsoft OS 2.0 descriptors, `set_length` bytes of them.
  static constexpr std::uint8_t kMicrosoftCapabilityLength = 28;
  constexpr void microsoft_capability(std::uint32_t windows_version, std::uint16_t set_length) {
    constexpr std::uint8_t kPlatformCapability = 5;
    /// {D8DD60DF-4589-4CC7-9CD2-659D9E648A9F}
    constexpr std::array<std::uint8_t, 16> kMicrosoftPlatform{
        0xDF, 0x60, 0xDD, 0xD8, 0x89, 0x45, 0xC7, 0x4C,
        0x9C, 0xD2, 0x65, 0x9D, 0x9E, 0x64, 0x8A, 0x9F,
    };
    u8(kMicrosoftCapabilityLength);
    type(Type::DeviceCapability);
    u8(kPlatformCapability);
    u8(0);
    std::ranges::copy(kMicrosoftPlatform, reserve(kMicrosoftPlatform.size()).begin());
    u32(windows_version);
    u16(set_length);
    u8(Descriptors::kMicrosoftRequest);
    u8(0);  // No other set of descriptors to switch to.
  }

 private:
  /// The class has the endpoint, but the probe has nothing to say on it, so the host may ask as
  /// rarely as it likes.
  constexpr void interrupt_endpoint(Endpoint address) {
    constexpr std::uint8_t kInterrupt = 3;
    u8(kEndpointLength);
    type(Type::Endpoint);
    u8(std::to_underlying(address));
    u8(kInterrupt);
    u16(8);
    u8(16);  // 16 ms at full speed, 4 s at high speed.
  }

  /// What a serial port of the CDC class can do, in four descriptors.
  constexpr void serial_functional() {
    enum class Subtype : std::uint8_t {
      Header = 0,
      CallManagement = 1,
      AbstractControl = 2,
      Union = 6,
    };
    const auto start = [this](std::uint8_t length, Subtype subtype) {
      u8(length);
      type(Type::CdcFunctional);
      u8(std::to_underlying(subtype));
    };
    constexpr std::uint8_t kHasLineCoding = 1U << 1;

    start(5, Subtype::Header);
    u16(0x0120);  // CDC 1.2.
    start(5, Subtype::CallManagement);
    u8(0);  // Calls are not the probe's business.
    u8(std::to_underlying(Interface::SerialData));
    start(4, Subtype::AbstractControl);
    u8(kHasLineCoding);
    start(5, Subtype::Union);
    u8(std::to_underlying(Interface::SerialControl));
    u8(std::to_underlying(Interface::SerialData));
  }

  /// USB 2.1: the version that introduced the binary object store.
  static constexpr std::uint16_t kUsbVersion = 0x0210;
  static constexpr std::uint8_t kControlPacketSize = 64;

  constexpr void type(Type value) { u8(std::to_underlying(value)); }

  constexpr void function(const Class& value) {
    u8(value.id);
    u8(value.subclass);
    u8(value.protocol);
  }
};

/// Writes Microsoft OS 2.0 descriptors: a set, holding one configuration, holding one subset
/// for each function that wants WinUSB.
class MicrosoftWriter : public ByteWriter {
  static constexpr std::string_view kPropertyName = "DeviceInterfaceGUIDs";
  static constexpr std::size_t kGuidLength = 38;
  static constexpr std::uint16_t kFunctionLength = 8;
  static constexpr std::uint16_t kCompatibleIdLength = 20;
  static constexpr std::uint16_t kPropertyNameLength = 2 * (kPropertyName.size() + 1);
  /// A list of one string: the string's own terminator, then the list's.
  static constexpr std::uint16_t kPropertyDataLength = 2 * (kGuidLength + 2);
  static constexpr std::uint16_t kPropertyLength = 10 + kPropertyNameLength + kPropertyDataLength;

 public:
  using ByteWriter::ByteWriter;

  /// Windows 8.1, the first version that reads these descriptors.
  static constexpr std::uint32_t kWindowsVersion = 0x0603'0000;

  static constexpr std::uint16_t kSetLength = 10;
  constexpr void set(std::uint16_t total_length) {
    u16(kSetLength);
    type(Type::Set);
    u32(kWindowsVersion);
    u16(total_length);
  }

  static constexpr std::uint16_t kConfigurationLength = 8;
  constexpr void configuration(std::uint16_t total_length) {
    u16(kConfigurationLength);
    type(Type::Configuration);
    u8(0);  // The configuration's index.
    u8(0);
    u16(total_length);
  }

  static constexpr std::uint16_t kWinUsbLength =
      kFunctionLength + kCompatibleIdLength + kPropertyLength;
  /// Asks for WinUSB on `interface`, and for `guid` as the name programs find it by.
  constexpr void winusb(Interface interface, std::string_view guid) {
    constexpr std::string_view kCompatibleId = "WINUSB";
    constexpr std::size_t kIdFieldLength = 16;  // Compatible ID and sub-compatible ID.
    constexpr std::uint16_t kStringList = 7;    // REG_MULTI_SZ

    u16(kFunctionLength);
    type(Type::Function);
    u8(std::to_underlying(interface));
    u8(0);
    u16(kWinUsbLength);

    u16(kCompatibleIdLength);
    type(Type::CompatibleId);
    std::ranges::copy(kCompatibleId, reserve(kIdFieldLength).begin());

    u16(kPropertyLength);
    type(Type::RegistryProperty);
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

  constexpr void type(Type value) { u16(std::to_underlying(value)); }

  constexpr void utf16(std::string_view text) {
    for (const char character : text) {
      u16(static_cast<std::uint8_t>(character));
    }
    u16(0);
  }
};

/// A descriptor of `kSize` bytes, built by the compiler. The build fails if `write` fills in
/// more or fewer.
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

using Standard = StandardWriter;
using Microsoft = MicrosoftWriter;

constexpr Descriptor<Standard, Standard::kDeviceLength> kDevice{
    [](Standard& out) { out.device(); }};

constexpr Descriptor<Standard, Standard::kDeviceQualifierLength> kDeviceQualifier{
    [](Standard& out) { out.device_qualifier(); }};

constexpr std::uint16_t kTotalLength = Standard::kConfigurationLength + Standard::kCmsisDapLength +
                                       Standard::kNativeLength + Standard::kAssociationLength +
                                       Standard::kSerialLength + Standard::kDfuRuntimeLength;

struct ConfigurationAt {
  Speed speed = Speed::High;
  Type kind = Type::Configuration;

  constexpr void operator()(Standard& out) const {
    out.configuration(kind, kTotalLength);
    out.cmsis_dap(speed);
    out.native(speed);
    out.serial_association();
    out.serial(speed);
    out.dfu_runtime();
  }
};

constexpr Descriptor<Standard, kTotalLength> kFullSpeed{ConfigurationAt{.speed = Speed::Full}};
constexpr Descriptor<Standard, kTotalLength> kHighSpeed{ConfigurationAt{.speed = Speed::High}};
constexpr Descriptor<Standard, kTotalLength> kFullSpeedOnRequest{
    ConfigurationAt{.speed = Speed::Full, .kind = Type::OtherSpeedConfiguration}};
constexpr Descriptor<Standard, kTotalLength> kHighSpeedOnRequest{
    ConfigurationAt{.speed = Speed::High, .kind = Type::OtherSpeedConfiguration}};

constexpr std::uint16_t kMicrosoftConfigurationLength =
    Microsoft::kConfigurationLength + (3 * Microsoft::kWinUsbLength);
constexpr std::uint16_t kMicrosoftLength = Microsoft::kSetLength + kMicrosoftConfigurationLength;

constexpr Descriptor<Microsoft, kMicrosoftLength> kMicrosoft{[](Microsoft& out) {
  /// The interface GUID that every CMSIS-DAP v2 probe uses.
  constexpr std::string_view kCmsisDapGuid = "{CDB3B5AD-293B-4663-AA36-1AAE46463776}";
  constexpr std::string_view kNativeGuid = "{08A3586E-F67E-4DD1-9BC9-AB93C4D19E3B}";
  constexpr std::string_view kDfuGuid = "{DDD52C07-B783-4D0B-A932-54C201E8D48B}";
  out.set(kMicrosoftLength);
  out.configuration(kMicrosoftConfigurationLength);
  out.winusb(Interface::CmsisDap, kCmsisDapGuid);
  out.winusb(Interface::Native, kNativeGuid);
  out.winusb(Interface::DfuRuntime, kDfuGuid);
}};

constexpr std::uint16_t kObjectStoreLength =
    Standard::kObjectStoreLength + Standard::kMicrosoftCapabilityLength;

constexpr Descriptor<Standard, kObjectStoreLength> kObjectStore{[](Standard& out) {
  out.object_store(kObjectStoreLength, 1);
  out.microsoft_capability(Microsoft::kWindowsVersion, kMicrosoftLength);
}};

}  // namespace

std::span<const std::uint8_t> Descriptors::device() { return kDevice.bytes(); }

std::span<const std::uint8_t> Descriptors::device_qualifier() { return kDeviceQualifier.bytes(); }

std::span<const std::uint8_t> Descriptors::configuration(Speed speed) {
  return (speed == Speed::High ? kHighSpeed : kFullSpeed).bytes();
}

std::span<const std::uint8_t> Descriptors::other_configuration(Speed speed) {
  return (speed == Speed::High ? kFullSpeedOnRequest : kHighSpeedOnRequest).bytes();
}

std::uint16_t Descriptors::function_length(Interface first) {
  switch (first) {
    case Interface::CmsisDap:
      return Standard::kCmsisDapLength;
    case Interface::Native:
      return Standard::kNativeLength;
    case Interface::SerialControl:
      return Standard::kSerialLength;
    case Interface::DfuRuntime:
      return Standard::kDfuRuntimeLength;
    default:
      return 0;
  }
}

std::span<const std::uint8_t> Descriptors::binary_object_store() { return kObjectStore.bytes(); }

std::span<const std::uint8_t> Descriptors::microsoft_os() { return kMicrosoft.bytes(); }

}  // namespace dseg::usb
