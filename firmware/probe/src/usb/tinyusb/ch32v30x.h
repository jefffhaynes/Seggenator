// What TinyUSB's driver for the high-speed USB controller takes from the vendor's device header:
// the controller's registers and its interrupt line. Having it here keeps the vendor's SDK out
// of the build. TinyUSB is written in C and expects these names, so this header is C.

#ifndef DSEG_CH32V30X_H
#define DSEG_CH32V30X_H

#include <stdint.h>

typedef struct {
  volatile uint8_t CONTROL;
  volatile uint8_t HOST_CTRL;
  volatile uint8_t INT_EN;
  volatile uint8_t DEV_AD;
  volatile uint16_t FRAME_NO;
  volatile uint8_t SUSPEND;
  volatile uint8_t RESERVED0;
  volatile uint8_t SPEED_TYPE;
  volatile uint8_t MIS_ST;
  volatile uint8_t INT_FG;
  volatile uint8_t INT_ST;
  volatile uint16_t RX_LEN;
  volatile uint16_t RESERVED1;
  volatile uint32_t ENDP_CONFIG;
  volatile uint32_t ENDP_TYPE;
  volatile uint32_t BUF_MODE;
  volatile uint32_t UEP0_DMA;
  // One register per endpoint, 1 to 15. TinyUSB names the first of each group and computes the
  // others' addresses from it.
  volatile uint32_t UEP1_RX_DMA;
  volatile uint32_t RESERVED_RX_DMA[14];
  volatile uint32_t UEP1_TX_DMA;
  volatile uint32_t RESERVED_TX_DMA[14];
  // One register per endpoint, 0 to 15.
  volatile uint16_t UEP0_MAX_LEN;
  volatile uint16_t RESERVED_MAX_LEN[31];
  volatile uint16_t UEP0_TX_LEN;
  volatile uint8_t UEP0_TX_CTRL;
  volatile uint8_t UEP0_RX_CTRL;
} USBHSD_TypeDef;

_Static_assert(__builtin_offsetof(USBHSD_TypeDef, ENDP_CONFIG) == 0x10, "wrong layout");
_Static_assert(__builtin_offsetof(USBHSD_TypeDef, UEP1_TX_DMA) == 0x5C, "wrong layout");
_Static_assert(__builtin_offsetof(USBHSD_TypeDef, UEP0_MAX_LEN) == 0x98, "wrong layout");
_Static_assert(__builtin_offsetof(USBHSD_TypeDef, UEP0_TX_LEN) == 0xD8, "wrong layout");

#define USBHS_BASE 0x40023400
#define USBHSD ((USBHSD_TypeDef*) USBHS_BASE)

typedef enum { USBHS_IRQn = 85 } IRQn_Type;

static inline volatile uint32_t* dseg_interrupt_register(uint32_t base, IRQn_Type irq) {
  return (volatile uint32_t*) (base + 4U * ((uint32_t) irq / 32U));
}

static inline void NVIC_EnableIRQ(IRQn_Type irq) {
  *dseg_interrupt_register(0xE000E100U, irq) = 1U << ((uint32_t) irq % 32U);
}

// The barrier makes sure that the interrupt cannot be taken any more once this returns.
static inline void NVIC_DisableIRQ(IRQn_Type irq) {
  *dseg_interrupt_register(0xE000E180U, irq) = 1U << ((uint32_t) irq % 32U);
  __asm volatile("fence.i");
}

#endif
