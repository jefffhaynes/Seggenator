// TinyUSB's build-time settings for the bootloader. The library reads them as macros and is
// written in C, so this header is C.

#ifndef DSEG_BOOT_TUSB_CONFIG_H
#define DSEG_BOOT_TUSB_CONFIG_H

#define CFG_TUSB_MCU OPT_MCU_CH32V307
#define CFG_TUSB_OS OPT_OS_NONE
#define CFG_TUSB_DEBUG 0

// What the library calls when one of its checks fails, before it returns an error. Without this it
// runs into a breakpoint instruction, which restarts the probe.
#define CFG_TUSB_DEBUG_BREAKPOINT tusb_check_failed_cb

#define CFG_TUD_ENABLED 1
#define CFG_TUD_WCH_USBIP_USBHS 1
#define CFG_TUD_MAX_SPEED OPT_MODE_HIGH_SPEED
#define CFG_TUD_ENDPOINT0_SIZE 64

#define CFG_TUD_DFU 1
// The transfer size in the DFU descriptor.
#define CFG_TUD_DFU_XFER_BUFSIZE 2048

#endif
