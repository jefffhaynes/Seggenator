/// The probe-hs pin map: CH32V305GBU6 in QFN-28, checked against the datasheet (V3.9, table
/// 3-1) and the netlist in `hardware/probe-hs`.
///
/// Two package pins carry two ports each, bonded together inside: PA4 with PA1, and PA8 with
/// PC9. Neither pair may have both ports driving.
///
/// The target side is behind six one-bit translators. Each one's direction input decides who
/// drives the line, and when that is the target, the translator drives the probe's side too:
///
/// | Translator | Line               | Direction input | High means              |
/// |------------|--------------------|-----------------|-------------------------|
/// | U4         | SWCLK, TCK         | `kTargetEnable` | the probe drives        |
/// | U5         | SWDIO, TMS         | `kDataOut`      | the probe drives        |
/// | U6         | TDI, serial out    | `kTargetEnable` | the probe drives        |
/// | U7         | TDO, SWO           | tied low        | (always from the target) |
/// | U8         | serial in          | tied low        | (always from the target) |
/// | U9         | nTRST              | `kTargetEnable` | the probe drives        |

#pragma once

#include "chip/gpio.hpp"

namespace dseg::board {

using chip::kGpioA;
using chip::kGpioB;
using chip::kGpioC;
using chip::kGpioD;
using chip::Pin;

/// SPI1's clock: SWCLK, onto U4. Shares that net with `kJtagClock` through R5 (220 Ohm).
inline constexpr Pin kSwdClock{kGpioA, 5};
/// SPI1's input: reads the probe's side of U5.
inline constexpr Pin kSwdDataIn{kGpioA, 6};
/// SPI1's output: drives the probe's side of U5 through R4 (470 Ohm). TMS in JTAG.
inline constexpr Pin kSwdDataOut{kGpioA, 7};

/// ADC channel 4: the target's supply through a 100k/100k divider.
inline constexpr Pin kTargetSupplySense{kGpioA, 4};
/// Bonded to `kTargetSupplySense`; always analog.
inline constexpr Pin kTargetSupplySenseTwin{kGpioA, 1};
/// USART1's input with remap 2: SWO.
inline constexpr Pin kTrace{kGpioA, 8};
/// Bonded to `kTrace`; never an output.
inline constexpr Pin kTraceTwin{kGpioC, 9};

/// High lets U4, U6 and U9 drive the target's SWCLK, TDI and nTRST.
inline constexpr Pin kTargetEnable{kGpioB, 10};
/// High lets U5 drive the target's SWDIO.
inline constexpr Pin kDataOut{kGpioB, 11};
/// High puts 3.3 V on the target's supply pin and lights the green LED.
inline constexpr Pin kTargetPower{kGpioB, 12};
/// SPI2's clock: TCK, onto the SWCLK net through R5.
inline constexpr Pin kJtagClock{kGpioB, 13};
/// SPI2's input: TDO, the same net as `kTrace`.
inline constexpr Pin kJtagDataIn{kGpioB, 14};
/// SPI2's output: TDI, onto U6.
inline constexpr Pin kJtagDataOut{kGpioB, 15};

/// ADC channel 12: the target's nRESET through a 1M/1M divider and a 10 nF filter.
inline constexpr Pin kTargetResetSense{kGpioC, 2};
/// The BOOT button, to ground.
inline constexpr Pin kBootButton{kGpioC, 3};
/// High turns on Q4, which pulls the target's nRESET low.
inline constexpr Pin kTargetResetDrive{kGpioC, 8};
/// UART4's output: the serial port to the target, onto the TDI net through R6 (220 Ohm).
inline constexpr Pin kSerialOut{kGpioC, 10};
/// UART4's input, from U8.
inline constexpr Pin kSerialIn{kGpioC, 11};
/// The blue LED, on while high.
inline constexpr Pin kStatusLed{kGpioC, 12};
/// nTRST, through U9: low holds the target's TAP in reset.
inline constexpr Pin kJtagReset{kGpioD, 2};

}  // namespace dseg::board
