// The two debug lines that bitbang_rvswdio.h drives, as a small interface so the same protocol
// code runs against real Linux GPIO (gpio_chardev.c) or a simulated target (test/sim_pins.c).
//
// SWCLK is always an output. SWDIO is an output while the host is sending and an input while the
// target is answering; pins_swdio_drive() and pins_swdio_release() switch it, and do nothing when
// the line is already in the requested state, so callers may call them for every bit.
#ifndef PI_FUNPROG_RVSWD_PINS_H
#define PI_FUNPROG_RVSWD_PINS_H

#include <stdint.h>

struct pins_config
{
	const char * chip_path; // GPIO character device, e.g. /dev/gpiochip0; NULL picks the 40-pin header's chip
	unsigned swdio;         // line offset on that chip; on a Raspberry Pi this is the BCM GPIO number
	unsigned swclk;
	int swdio_pull_up;      // enable the SoC's pull-up on SWDIO while it is an input
};

// Claims both lines and leaves them as inputs (not driving the target). Returns 0 or -1.
int pins_open( const struct pins_config * cfg );
void pins_close( void );

// Drives SWCLK high and SWDIO high: the idle state between frames.
void pins_idle( void );
// Stops driving both lines, so a target that is unplugged or powered down is not back-fed.
void pins_release_all( void );

void pins_swclk( int high );
void pins_swdio_drive( int high );
void pins_swdio_release( void );
int pins_swdio_read( void );

// Non-zero once any GPIO operation has failed since pins_open().
int pins_failed( void );

// Busy-waits for the given number of nanoseconds (the simulated build returns at once).
void pins_delay_ns( uint32_t ns );

#endif
