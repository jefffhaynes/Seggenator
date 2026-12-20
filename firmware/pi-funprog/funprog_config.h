// Build options for the funprog programmer core (ch32fun/minichlink/funprog) as used by pi-funprog.
// Only the two-wire RVSWD protocol is built: it is what the CH32V20x/V30x family speaks, and the
// single-wire SWIO protocol of the CH32V003 needs sub-microsecond pulse widths that a Linux
// process cannot produce reliably.
#ifndef PROGRAMMER_CONFIG_H
#define PROGRAMMER_CONFIG_H

#ifndef DEBUG_PRINT
#define DEBUG_PRINT              0
#endif
#define OLD_SWD_SUPPORT          0 // the long-frame protocol of the CH32V103 and CH57x/58x

#define CH5xx_SUPPORT            0
#define CH5xx_EEPROM             0
#define CH5xx_OPTIONS            0
#define CH5xx_UNLOCK             0
#define UPDI_SUPPORT             0
#define USB_HID_INTERFACE        0
#define USB_VENDOR_INTERFACE     0
#define WEBSOCKET_INTERFACE      0
#define WEB_INTERFACE            0
#define BLE_INTERFACE            0
#define SERIAL_INTERFACE         1
#define MCO_FUNCTION             0

#define PROGRAMMER_TYPE_UNKNOWN  0
#define PROGRAMMER_TYPE_ESP32S2  1
#define PROGRAMMER_TYPE_CH32V003 2
#define PROGRAMMER_TYPE_CH570    3
#define PROGRAMMER_TYPE_ESP32    4
#define PROGRAMMER_TYPE_SWADGE   5
#define PROGRAMMER_TYPE_ATMEGA   6

#define HAS_MCO                  (MCO_FUNCTION << 12)
#define HAS_BLE                  (BLE_INTERFACE << 11)
#define HAS_WEB_UI               (WEB_INTERFACE << 10)
#define HAS_WEBSOCKET            (WEBSOCKET_INTERFACE << 9)
#define HAS_USB_VENDOR           (USB_VENDOR_INTERFACE << 8)
#define HAS_USB_HID              (USB_HID_INTERFACE << 7)
#define HAS_SERIAL               (SERIAL_INTERFACE << 6)
#define HAS_UPDI_SUPPORT         (UPDI_SUPPORT << 5)
#define HAS_CH5xx_UNLOCK         (CH5xx_UNLOCK << 3)
#define HAS_CH5xx_OPTIONS        (CH5xx_OPTIONS << 2)
#define HAS_CH5xx_EEPROM         (CH5xx_EEPROM << 1)
#define HAS_CH5xx_SUPPORT        (CH5xx_SUPPORT << 0)

#define CAPABILITIES             (HAS_SERIAL)

// minichlink asks the ESP32 and ATmega programmer types to switch baud rate, which means nothing on
// a pseudo-terminal, so pi-funprog reports itself as an unknown (generic) funprog.
#define PROGRAMMER_TYPE          PROGRAMMER_TYPE_UNKNOWN

#define MAX_IN_TIMEOUT           1000

#endif
