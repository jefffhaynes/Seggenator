// TinyUSB's build-time settings for the application.

#ifndef DSEG_TUSB_CONFIG_H
#define DSEG_TUSB_CONFIG_H

#include "common_settings.h"

// Restarts the probe into its bootloader when the host asks for a DFU detach.
#define CFG_TUD_DFU_RUNTIME 1

#endif
