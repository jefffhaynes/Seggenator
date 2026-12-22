/*
 * Lists USB devices through the C API.
 *
 * Build against the import library produced by `cargo build -p dseg-capi`, for example with
 * MSVC from the repository root:
 *
 *     cl /I crates\dseg-capi\include crates\dseg-capi\examples\list_devices.c ^
 *        target\debug\dseg_capi.dll.lib
 *
 * and run it with dseg_capi.dll on the PATH or next to the executable.
 */
#include <stdio.h>

#include "dseg.h"

static const char *or_dash(const char *s) { return s ? s : "-"; }

int main(void) {
    DsegUsbDeviceList *list = NULL;
    if (dseg_usb_list(&list) != DSEG_OK) {
        fprintf(stderr, "dseg_usb_list failed: %s\n", or_dash(dseg_last_error()));
        return 1;
    }
    printf("dseg %s, %zu USB devices\n", dseg_version(), dseg_usb_list_len(list));
    for (size_t i = 0; i < dseg_usb_list_len(list); i++) {
        const DsegUsbDevice *d = dseg_usb_list_get(list, i);
        printf("%-8s %04x:%04x  %-14s %s%s%s\n", d->location, d->vendor_id, d->product_id,
               or_dash(d->serial_number), or_dash(d->product),
               d->kind == DSEG_DEVICE_KIND_DEBUG_PROBE ? "  [probe] " : "",
               d->kind == DSEG_DEVICE_KIND_DEBUG_PROBE ? d->known_name : "");
    }
    dseg_usb_list_free(list);
    return 0;
}
