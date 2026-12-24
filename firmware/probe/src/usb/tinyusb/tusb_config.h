// TinyUSB's build-time settings. The library reads them as macros and is written in C, so this
// header is C.

#ifndef DSEG_TUSB_CONFIG_H
#define DSEG_TUSB_CONFIG_H

#define CFG_TUSB_MCU OPT_MCU_CH32V307
#define CFG_TUSB_OS OPT_OS_NONE
#define CFG_TUSB_DEBUG 0

#define CFG_TUD_ENABLED 1
#define CFG_TUD_WCH_USBIP_USBHS 1
#define CFG_TUD_MAX_SPEED OPT_MODE_HIGH_SPEED
#define CFG_TUD_ENDPOINT0_SIZE 64

// Restarts the probe into its bootloader when the host asks for a DFU detach.
#define CFG_TUD_DFU_RUNTIME 1

#endif
