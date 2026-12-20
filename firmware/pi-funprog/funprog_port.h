// Platform hooks the funprog core (funprog_logic.h) expects, for a Linux process.
#ifndef FUNPROG_PORT_H
#define FUNPROG_PORT_H

#include <stdio.h>
#include <time.h>

#include "rvswd_pins.h"

#if DEBUG_PRINT
#define FUN_PRINTF_DEBUG( format, args... ) fprintf( stderr, format, ##args )
#else
#define FUN_PRINTF_DEBUG( format, args... ) do { } while( 0 )
#endif

// No status LED, and the target is powered from its own USB connection, not by the programmer.
#define STATUS_LED_ON
#define STATUS_LED_OFF
#define POWER_SETUP
#define POWER_ON
#define POWER_OFF

static void host_sleep_us( unsigned long us )
{
	if( us < 100 )
	{
		pins_delay_ns( (uint32_t)us * 1000u );
		return;
	}
	struct timespec ts = { (time_t)( us / 1000000u ), (long)( us % 1000000u ) * 1000L };
	while( nanosleep( &ts, &ts ) != 0 )
		;
}

#define DELAY_US( n ) host_sleep_us( (unsigned long)( n ) )
#define DELAY_MS( n ) host_sleep_us( (unsigned long)( n ) * 1000u )

#define IRAM

// minichlink -X passes programmer-specific commands; pi-funprog has none.
static void VendorCommand( const char * buffer, unsigned short len )
{
	(void)buffer;
	(void)len;
}

static void ExitProgrammer( void )
{
}

#endif
