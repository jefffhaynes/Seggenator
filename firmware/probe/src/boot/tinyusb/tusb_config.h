// TinyUSB's build-time settings for the bootloader.

#ifndef DSEG_BOOT_TUSB_CONFIG_H
#define DSEG_BOOT_TUSB_CONFIG_H

#include "common_settings.h"

#define CFG_TUD_DFU 1
// The transfer size in the DFU descriptor.
#define CFG_TUD_DFU_XFER_BUFSIZE 2048

#endif
