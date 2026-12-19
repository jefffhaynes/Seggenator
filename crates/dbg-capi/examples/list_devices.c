/*
 * Lists USB devices through the C API.
 *
 * Build against the import library produced by `cargo build -p dbg-capi`, for example with
 * MSVC from the repository root:
 *
 *     cl /I crates\dbg-capi\include crates\dbg-capi\examples\list_devices.c ^
 *        target\debug\dbg_capi.dll.lib
 *
 * and run it with dbg_capi.dll on the PATH or next to the executable.
 */
#include <stdio.h>

#include "dbg.h"

static const char *or_dash(const char *s) { return s ? s : "-"; }

int main(void) {
    DbgUsbDeviceList *list = NULL;
    if (dbg_usb_list(&list) != DBG_OK) {
        fprintf(stderr, "dbg_usb_list failed: %s\n", or_dash(dbg_last_error()));
        return 1;
    }
    printf("dbg %s, %zu USB devices\n", dbg_version(), dbg_usb_list_len(list));
    for (size_t i = 0; i < dbg_usb_list_len(list); i++) {
        const DbgUsbDevice *d = dbg_usb_list_get(list, i);
        printf("%-8s %04x:%04x  %-14s %s%s%s\n", d->location, d->vendor_id, d->product_id,
               or_dash(d->serial_number), or_dash(d->product),
               d->kind == DBG_DEVICE_KIND_DEBUG_PROBE ? "  [probe] " : "",
               d->kind == DBG_DEVICE_KIND_DEBUG_PROBE ? d->known_name : "");
    }
    dbg_usb_list_free(list);
    return 0;
}
