// WCH two-wire debug (RVSWD) by bit-banging two Linux GPIO lines: the platform half of
// ch32fun/minichlink/funprog/funprog_rvswdio.h, which must be included first.
//
// Frame layout and bit values follow the ATmega and ESP32 funprog ports (monte-monte/funprog_atmega,
// monte-monte/funprog_esp32), which program the CH32V305 on real hardware. One frame is START, 52
// data clocks and a final clock plus STOP:
//   address (7, host)  R/W (1, host, 1 = write)  parity (1, host, even over address and R/W)
//   3 clocks with SWDIO released, then 2 host bits (0, 0)
//   data (32, host for a write, target for a read)  parity (1, even over the data)
//   3 clocks with SWDIO released, then 2 host bits (1, 0), then the STOP sequence.
// All fields are MSB first. The target samples SWDIO on the rising edge of SWCLK, and a level
// change of SWDIO while SWCLK is high is a START (falling) or STOP (rising) condition.
//
// One difference from the microcontroller ports: they release SWDIO while SWCLK is still high, a few
// tens of nanoseconds before pulling SWCLK low. Here every GPIO operation is a system call of a
// microsecond or more, and the target holds SWDIO up with a pull-up, so a line released while SWCLK
// is high would rise before SWCLK fell: the target would see a STOP in the middle of the frame.
// This port therefore only ever changes SWDIO while SWCLK is low.
//
// The single-wire SWIO protocol (CH32V003) is not implemented: its 0/1 pulse widths are a few
// hundred nanoseconds and cannot be produced from user space. Those entry points report failure, so
// the funprog core moves on to RVSWD when it probes the target.
#ifndef PI_FUNPROG_BITBANG_RVSWDIO_H
#define PI_FUNPROG_BITBANG_RVSWDIO_H

#include <stdint.h>

#include "rvswd_pins.h"

// Half of one SWCLK period at PROTOCOL_SPEED_DEFAULT, in nanoseconds, on top of the time the GPIO
// calls themselves take. Set from the command line before the first command is handled.
static uint32_t rvswd_half_period_ns = 500;

// START and STOP hold times. The microcontroller ports use about 250 ns.
#define RVSWD_EDGE_NS 500u
// Idle time after STOP before the next START; the ATmega port notes 2 us is sometimes too short.
#define RVSWD_STOP_IDLE_NS 4000u

static inline void Send1BitSWIO( struct SWIOState * state ) { (void)state; }
static inline void Send0BitSWIO( struct SWIOState * state ) { (void)state; }
static inline int ReadBitSWIO( struct SWIOState * state ) { (void)state; return 0; }

static inline void SendBitRVSWD( struct SWIOState * state, int val )
{
	pins_swclk( 0 );
	pins_swdio_drive( val );
	pins_delay_ns( (uint32_t)state->t1coeff );
	pins_swclk( 1 );
	pins_delay_ns( (uint32_t)state->t1coeff );
}

static inline int ReadBitRVSWD( struct SWIOState * state )
{
	pins_swclk( 0 );
	pins_swdio_release();
	pins_delay_ns( (uint32_t)state->t1coeff );
	int r = pins_swdio_read();
	pins_swclk( 1 );
	pins_delay_ns( (uint32_t)state->t1coeff );
	return r;
}

static void RVSWDStart( void )
{
	// Idle (both high; a no-op after the previous frame's STOP), then SWDIO falls while SWCLK is
	// high: START.
	pins_idle();
	pins_delay_ns( RVSWD_EDGE_NS );
	pins_swdio_drive( 0 );
	pins_delay_ns( RVSWD_EDGE_NS );
}

static void SWDStop( struct SWIOState * state )
{
	(void)state;
	pins_swclk( 0 );
	pins_delay_ns( RVSWD_EDGE_NS );
	pins_swdio_drive( 0 );
	pins_delay_ns( RVSWD_EDGE_NS );
	pins_swclk( 1 );
	pins_delay_ns( RVSWD_EDGE_NS );
	pins_swdio_drive( 1 );
	pins_delay_ns( RVSWD_STOP_IDLE_NS );
}

static void RVFinishRegop( struct SWIOState * state )
{
	ReadBitRVSWD( state );
	ReadBitRVSWD( state );
	ReadBitRVSWD( state );
	SendBitRVSWD( state, 1 );
	SendBitRVSWD( state, 0 );
	SWDStop( state );
}

static void MCFWriteReg32( struct SWIOState * state, uint8_t command, uint32_t value )
{
	if( state->opmode != 2 )
		return;

	RVSWDStart();
	int parity = 1; // the R/W bit, 1 for a write
	for( uint32_t mask = 1u << 6; mask; mask >>= 1 )
	{
		int v = !!( command & mask );
		parity ^= v;
		SendBitRVSWD( state, v );
	}
	SendBitRVSWD( state, 1 );
	SendBitRVSWD( state, parity );
	ReadBitRVSWD( state );
	ReadBitRVSWD( state );
	ReadBitRVSWD( state );
	SendBitRVSWD( state, 0 );
	SendBitRVSWD( state, 0 );

	parity = 0;
	for( uint32_t mask = 1u << 31; mask; mask >>= 1 )
	{
		int v = !!( value & mask );
		parity ^= v;
		SendBitRVSWD( state, v );
	}
	SendBitRVSWD( state, parity );
	RVFinishRegop( state );
}

// Returns 0 on success, -1 on a parity error or when the protocol is not RVSWD.
static int MCFReadReg32( struct SWIOState * state, uint8_t command, uint32_t * value )
{
	if( state->opmode != 2 )
		return -1;

	RVSWDStart();
	int parity = 0; // the R/W bit, 0 for a read
	for( uint32_t mask = 1u << 6; mask; mask >>= 1 )
	{
		int v = !!( command & mask );
		parity ^= v;
		SendBitRVSWD( state, v );
	}
	SendBitRVSWD( state, 0 );
	SendBitRVSWD( state, parity );
	ReadBitRVSWD( state );
	ReadBitRVSWD( state );
	ReadBitRVSWD( state );
	SendBitRVSWD( state, 0 );
	SendBitRVSWD( state, 0 );

	uint32_t rval = 0;
	parity = 0;
	for( int i = 0; i < 32; i++ )
	{
		int r = ReadBitRVSWD( state );
		rval = ( rval << 1 ) | (uint32_t)r;
		parity ^= r;
	}
	int target_parity = ReadBitRVSWD( state );
	RVFinishRegop( state );
	if( target_parity != parity || pins_failed() )
		return -1;
	*value = rval;
	return 0;
}

static inline void ConfigureIOForRVSWD( struct SWIOState * state )
{
	(void)state;
	pins_idle();
}

static inline void ConfigureIOForRVSWIO( struct SWIOState * state )
{
	(void)state;
}

static void SetProtocolSpeed( struct SWIOState * state, enum ProtocolSpeed speed )
{
	switch( speed )
	{
	case PROTOCOL_SPEED_DEFAULT:
		state->t1coeff = (int)rvswd_half_period_ns;
		break;
	case PROTOCOL_SPEED_MEDIUM:
		state->t1coeff = (int)( rvswd_half_period_ns * 2u );
		break;
	case PROTOCOL_SPEED_CUSTOM:
	case PROTOCOL_SPEED_LOW:
		state->t1coeff = (int)( rvswd_half_period_ns * 4u );
		break;
	}
	state->protocol_speed = speed;
}

#endif
