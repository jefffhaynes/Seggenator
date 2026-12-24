#include "boot/descriptors.hpp"

#include <string_view>
#include <utility>

#include "board/identity.hpp"
#include "usb/descriptor_writer.hpp"

namespace dseg::boot {
namespace {

using board::Identity;
using usb::ClassCode;
using usb::Descriptor;
using usb::DescriptorType;
using usb::MicrosoftWriter;
using usb::StandardWriter;

/// "Look at the interface."
constexpr ClassCode kPerInterface{.id = 0, .subclass = 0, .protocol = 0};
constexpr ClassCode kDfuMode{.id = 0xFE, .subclass = 0x01, .protocol = 0x02};

constexpr Descriptor<StandardWriter, StandardWriter::kDeviceLength> kDevice{
    [](StandardWriter& out) {
      out.device(kPerInterface, Identity::kVendorId, Identity::kBootloaderProductId);
    }};

constexpr Descriptor<StandardWriter, StandardWriter::kDeviceQualifierLength> kDeviceQualifier{
    [](StandardWriter& out) { out.device_qualifier(kPerInterface); }};

constexpr std::uint16_t kTotalLength = StandardWriter::kConfigurationLength +
                                       StandardWriter::kInterfaceLength +
                                       StandardWriter::kDfuFunctionalLength;

struct ConfigurationAs {
  DescriptorType type = DescriptorType::Configuration;

  constexpr void operator()(StandardWriter& out) const {
    constexpr std::uint8_t kApplicationName = std::to_underlying(usb::CommonName::SerialNumber) + 1;
    out.configuration({
        .type = type,
        .total_length = kTotalLength,
        .interfaces = 1,
        .milliamps = 100,
    });
    out.interface({.number = 0, .endpoints = 0, .code = kDfuMode, .name = kApplicationName});
    // The host can ask how the update went, before the probe restarts by itself.
    out.dfu_functional(StandardWriter::kCanDownload | StandardWriter::kManifestationTolerant,
                       Descriptors::kBlockSize);
  }
};

// The same at every speed, because the interface has no endpoints.
constexpr Descriptor<StandardWriter, kTotalLength> kConfiguration{ConfigurationAs{}};
constexpr Descriptor<StandardWriter, kTotalLength> kConfigurationOnRequest{
    ConfigurationAs{.type = DescriptorType::OtherSpeedConfiguration}};

constexpr std::uint16_t kMicrosoftLength =
    MicrosoftWriter::kSetLength + MicrosoftWriter::kWinUsbLength;

constexpr Descriptor<MicrosoftWriter, kMicrosoftLength> kMicrosoft{[](MicrosoftWriter& out) {
  out.set(kMicrosoftLength);
  out.winusb("{9FD7E0D7-91D8-4CBE-BBD3-B4A642DA2B0B}");
}};

constexpr Descriptor<StandardWriter, StandardWriter::kObjectStoreLength> kObjectStore{
    [](StandardWriter& out) { out.object_store(kMicrosoftLength); }};

constexpr usb::DeviceDescription::Configuration kAtEitherSpeed{
    .in_use = kConfiguration.bytes(),
    .at_other_speed = kConfigurationOnRequest.bytes(),
};

}  // namespace

constinit const usb::DeviceDescription Descriptors::kDescription{
    .device = kDevice.bytes(),
    .qualifier = kDeviceQualifier.bytes(),
    .full_speed = kAtEitherSpeed,
    .high_speed = kAtEitherSpeed,
    .binary_object_store = kObjectStore.bytes(),
    .microsoft_os = kMicrosoft.bytes(),
};

}  // namespace dseg::boot
