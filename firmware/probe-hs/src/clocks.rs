//! Clock tree.
//!
//! | Clock | Frequency | Source |
//! |---|---|---|
//! | HSE | 12 MHz | Y1 |
//! | SYSCLK, HCLK | 144 MHz | PLL, 12 MHz x 12 |
//! | PCLK1 (APB1: SPI2, UART4) | 144 MHz | HCLK / 1 |
//! | PCLK2 (APB2: SPI1, USART1, ADC1, TIM1, TIM8) | 72 MHz | HCLK / 2 |
//! | ADC | 12 MHz | PCLK2 / 6 |
//! | USBHS PHY PLL reference | 4 MHz | HSE / 3 |
//!
//! USB high speed needs the core at 48, 96 or 144 MHz (WCH's USBHS notes); 144 MHz gives
//! the most time per SWD bit.
//!
//! APB2 runs at half speed because the ADC's prescaler divides PCLK2 by at most 8 and the
//! ADC clock may not exceed 14 MHz (datasheet table 4-42): 144 / 8 = 18 MHz would be out of
//! spec. Halving PCLK2 costs nothing on SPI1 (72 / 2 = 36 MHz is still the fastest SWD
//! clock) but halves USART1's top rate, so NRZ SWO tops out at 4.5 Mbaud instead of 9.
//! Timers on APB2 still count at 144 MHz (the timer clock doubles when the APB prescaler
//! isn't 1).

use ch32_hal as hal;
use hal::rcc::{
    AHBPrescaler, APBPrescaler, HsPll, HsPllPrescaler, HsPllSource, Hse, HseMode, LsConfig, Pll,
    PllMul, PllPreDiv, PllSource, Sysclk,
};
use hal::time::Hertz;

/// Core and AHB clock.
pub const HCLK_HZ: u32 = 144_000_000;
/// APB1 clock (SPI2, UART4).
pub const PCLK1_HZ: u32 = HCLK_HZ;
/// APB2 clock (SPI1, USART1, ADC1).
pub const PCLK2_HZ: u32 = HCLK_HZ / 2;

/// The HAL configuration for this clock tree.
pub fn config() -> hal::Config {
    hal::Config {
        rcc: hal::rcc::Config {
            hse: Some(Hse {
                freq: Hertz(12_000_000),
                mode: HseMode::Oscillator,
            }),
            sys: Sysclk::PLL,
            pll_src: PllSource::HSE,
            pll: Some(Pll {
                prediv: PllPreDiv::DIV1,
                mul: PllMul::MUL12,
            }),
            pllx: None,
            ahb_pre: AHBPrescaler::DIV1,
            apb1_pre: APBPrescaler::DIV1,
            apb2_pre: APBPrescaler::DIV2,
            ls: LsConfig::default_lsi(),
            hspll_src: HsPllSource::HSE,
            hspll: Some(HsPll {
                pre: HsPllPrescaler::DIV3,
            }),
        },
        ..Default::default()
    }
}
