#include "usb/descriptors.hpp"

#include <cstddef>
#include <cstdint>
#include <string_view>
#include <utility>

#include "board/identity.hpp"
#include "usb/descriptor_writer.hpp"

namespace dseg::usb {
namespace {

using board::Identity;

/// "Look at the interfaces." Windows treats the probe as several functions because of it.
constexpr ClassCode kComposite{.id = 0xEF, .subclass = 0x02, .protocol = 0x01};
constexpr ClassCode kVendor{.id = 0xFF, .subclass = 0x00, .protocol = 0x00};
/// A modem controlled by AT commands, though nothing here understands any: the class that serial
/// ports use.
constexpr ClassCode kSerialControl{.id = 0x02, .subclass = 0x02, .protocol = 0x00};
constexpr ClassCode kSerialData{.id = 0x0A, .subclass = 0x00, .protocol = 0x00};
constexpr ClassCode kDfuRuntime{.id = 0xFE, .subclass = 0x01, .protocol = 0x01};

/// Writes the descriptors of the probe's functions.
class FunctionWriter : public StandardWriter {
  static constexpr std::uint8_t kEndpointLength = 7;

 public:
  using StandardWriter::StandardWriter;

  /// CMSIS-DAP v2 asks for the endpoints in this order.
  static constexpr std::size_t kCmsisDapLength = kInterfaceLength + (3 * kEndpointLength);
  constexpr void cmsis_dap(Speed speed) {
    interface(Interface::CmsisDap, 3, kVendor, FunctionName::CmsisDap);
    bulk_endpoint(Endpoint::DapRequest, speed);
    bulk_endpoint(Endpoint::DapAnswer, speed);
    bulk_endpoint(Endpoint::DapTrace, speed);
  }

  static constexpr std::size_t kNativeLength = kInterfaceLength + (2 * kEndpointLength);
  constexpr void native(Speed speed) {
    interface(Interface::Native, 2, kVendor, FunctionName::Native);
    bulk_endpoint(Endpoint::NativeRequest, speed);
    bulk_endpoint(Endpoint::NativeAnswer, speed);
  }

  /// Tells the host that the two interfaces after it are one function.
  static constexpr std::uint8_t kAssociationLength = 8;
  constexpr void serial_association() {
    begin(kAssociationLength, DescriptorType::InterfaceAssociation);
    u8(std::to_underlying(Interface::SerialControl));
    u8(2);  // Interfaces.
    class_code(kSerialControl);
    u8(std::to_underlying(FunctionName::Serial));
  }

  static constexpr std::size_t kSerialFunctionalLength = 5 + 5 + 4 + 5;
  static constexpr std::size_t kSerialLength = (std::size_t{2} * kInterfaceLength) +
                                               kSerialFunctionalLength +
                                               (std::size_t{3} * kEndpointLength);
  constexpr void serial(Speed speed) {
    interface(Interface::SerialControl, 1, kSerialControl, FunctionName::Serial);
    serial_functional();
    interrupt_endpoint(Endpoint::SerialNotification);
    interface(Interface::SerialData, 2, kSerialData, FunctionName::Serial);
    bulk_endpoint(Endpoint::SerialFromHost, speed);
    bulk_endpoint(Endpoint::SerialToHost, speed);
  }

  static constexpr std::size_t kDfuRuntimeLength = kInterfaceLength + kDfuFunctionalLength;
  constexpr void dfu_runtime() {
    constexpr std::uint16_t kTransferSize = 64;  // Only the bootloader makes any.
    interface(Interface::DfuRuntime, 0, kDfuRuntime, FunctionName::Dfu);
    // Leaving the detaching to a bus reset from the host does not work on Windows, where libusb
    // cannot reset the bus and reports success all the same.
    dfu_functional(kCanDownload | kWillDetach, kTransferSize);
  }

 private:
  constexpr void interface(Interface number, std::uint8_t endpoints, const ClassCode& code,
                           FunctionName name) {
    StandardWriter::interface({
        .number = std::to_underlying(number),
        .endpoints = endpoints,
        .code = code,
        .name = std::to_underlying(name),
    });
  }

  constexpr void bulk_endpoint(Endpoint address, Speed speed) {
    constexpr std::uint8_t kBulk = 2;
    begin(kEndpointLength, DescriptorType::Endpoint);
    u8(std::to_underlying(address));
    u8(kBulk);
    u16(Descriptors::bulk_packet_size(speed));
    u8(0);  // Polling interval; bulk endpoints have none.
  }

  /// The class has the endpoint, but the probe has nothing to say on it, so the host may ask as
  /// rarely as it likes.
  constexpr void interrupt_endpoint(Endpoint address) {
    constexpr std::uint8_t kInterrupt = 3;
    begin(kEndpointLength, DescriptorType::Endpoint);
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
      begin(length, DescriptorType::CdcFunctional);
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
};

using Microsoft = MicrosoftWriter;

constexpr Descriptor<StandardWriter, StandardWriter::kDeviceLength> kDevice{
    [](StandardWriter& out) { out.device(kComposite, Identity::kVendorId, Identity::kProductId); }};

constexpr Descriptor<StandardWriter, StandardWriter::kDeviceQualifierLength> kDeviceQualifier{
    [](StandardWriter& out) { out.device_qualifier(kComposite); }};

constexpr std::uint16_t kTotalLength =
    FunctionWriter::kConfigurationLength + FunctionWriter::kCmsisDapLength +
    FunctionWriter::kNativeLength + FunctionWriter::kAssociationLength +
    FunctionWriter::kSerialLength + FunctionWriter::kDfuRuntimeLength;

struct ConfigurationAt {
  Speed speed = Speed::High;
  DescriptorType type = DescriptorType::Configuration;

  constexpr void operator()(FunctionWriter& out) const {
    out.configuration({
        .type = type,
        .total_length = kTotalLength,
        .interfaces = std::to_underlying(Interface::Count),
        // The probe takes up to 200 mA, and a target that it powers another 300 mA.
        .milliamps = 500,
    });
    out.cmsis_dap(speed);
    out.native(speed);
    out.serial_association();
    out.serial(speed);
    out.dfu_runtime();
  }
};

using Configuration = Descriptor<FunctionWriter, kTotalLength>;
constexpr Configuration kFullSpeed{ConfigurationAt{.speed = Speed::Full}};
constexpr Configuration kHighSpeed{ConfigurationAt{.speed = Speed::High}};
constexpr Configuration kFullSpeedOnRequest{
    ConfigurationAt{.speed = Speed::Full, .type = DescriptorType::OtherSpeedConfiguration}};
constexpr Configuration kHighSpeedOnRequest{
    ConfigurationAt{.speed = Speed::High, .type = DescriptorType::OtherSpeedConfiguration}};

constexpr std::uint16_t kMicrosoftFunctionLength =
    Microsoft::kFunctionLength + Microsoft::kWinUsbLength;
constexpr std::uint16_t kMicrosoftConfigurationLength =
    Microsoft::kConfigurationLength + (3 * kMicrosoftFunctionLength);
constexpr std::uint16_t kMicrosoftLength = Microsoft::kSetLength + kMicrosoftConfigurationLength;

constexpr Descriptor<Microsoft, kMicrosoftLength> kMicrosoft{[](Microsoft& out) {
  /// The interface GUID that every CMSIS-DAP v2 probe uses.
  constexpr std::string_view kCmsisDapGuid = "{CDB3B5AD-293B-4663-AA36-1AAE46463776}";
  constexpr std::string_view kNativeGuid = "{08A3586E-F67E-4DD1-9BC9-AB93C4D19E3B}";
  constexpr std::string_view kDfuGuid = "{DDD52C07-B783-4D0B-A932-54C201E8D48B}";
  out.set(kMicrosoftLength);
  out.configuration(kMicrosoftConfigurationLength);
  const auto winusb = [&out](Interface interface, std::string_view guid) {
    out.function(std::to_underlying(interface), kMicrosoftFunctionLength);
    out.winusb(guid);
  };
  winusb(Interface::CmsisDap, kCmsisDapGuid);
  winusb(Interface::Native, kNativeGuid);
  winusb(Interface::DfuRuntime, kDfuGuid);
}};

constexpr Descriptor<StandardWriter, StandardWriter::kObjectStoreLength> kObjectStore{
    [](StandardWriter& out) { out.object_store(kMicrosoftLength); }};

}  // namespace

constexpr DeviceDescription Descriptors::kDescription{
    .device = kDevice.bytes(),
    .qualifier = kDeviceQualifier.bytes(),
    .full_speed = {.in_use = kFullSpeed.bytes(), .at_other_speed = kFullSpeedOnRequest.bytes()},
    .high_speed = {.in_use = kHighSpeed.bytes(), .at_other_speed = kHighSpeedOnRequest.bytes()},
    .binary_object_store = kObjectStore.bytes(),
    .microsoft_os = kMicrosoft.bytes(),
};

std::uint16_t Descriptors::function_length(Interface first) {
  switch (first) {
    case Interface::CmsisDap:
      return FunctionWriter::kCmsisDapLength;
    case Interface::Native:
      return FunctionWriter::kNativeLength;
    case Interface::SerialControl:
      return FunctionWriter::kSerialLength;
    case Interface::DfuRuntime:
      return FunctionWriter::kDfuRuntimeLength;
    default:
      return 0;
  }
}

}  // namespace dseg::usb
