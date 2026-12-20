// rvswd_pins.h backed by a simulated RVSWD target instead of GPIO, for testing pi-funprog and
// minichlink end to end on any Linux machine.
//
// The target decodes the 52-clock short frame described in bitbang_rvswdio.h on every pin change,
// answers reads from a small debug-module register file, and checks the host's side of the wire:
//   - every frame is START, 53 clocks, STOP, with correct even parity on the header and on write data;
//   - the host never changes SWDIO while SWCLK is high inside a frame (that would be a START or STOP);
//   - the host never drives SWDIO on a clock edge where the target is driving it;
//   - the host only samples SWDIO while SWCLK is low and while it is not driving the line itself.
// The target drives its data bits right after the rising edge before them, as the real parts do,
// and nobody drives the released "padding" clocks, so they read as the pull-up's 1.
//
// Behind the wire sits just enough of a debug module for minichlink to identify a CH32V305 with
// unprotected flash: the chip ID in register 0x7f, abstract register access to x8 and marchid, and
// a program buffer that runs the loads minichlink uses to read memory (c.lw/lw/lb x8, 0(x8)).
//
// Results are printed to stderr when the host releases the lines at the end of a minichlink run,
// as a line starting "sim:" with errors=N.
#include "../rvswd_pins.h"

#include <stdio.h>
#include <string.h>

#define FRAME_CLOCKS 53

static int clk = 1;
static int host_drives, host_level = 1;
static int target_drives, target_level = 1;
static int failed;

static int in_frame;
static int nbits;
static int bits[FRAME_CLOCKS + 8];
static int is_read;
static uint32_t read_value;

// Debug-module registers by DMI address.
#define DM_DATA0 0x04
#define DM_CONTROL 0x10
#define DM_STATUS 0x11
#define DM_ABSTRACTCS 0x16
#define DM_COMMAND 0x17
#define DM_PROGBUF0 0x20
#define DM_CHIPID 0x7f

#define SIM_CHIP_ID 0x30500508u // CH32V305 family code in the top 12 bits
#define SIM_MARCHID 0xdc68d886u

static uint32_t regs[128];
static uint32_t x8;
static unsigned frames, reads, writes, errors, overlaps, unsupported;

static void error( const char * what )
{
	errors++;
	if( errors <= 20 )
		fprintf( stderr, "sim: error: %s (frame %u, clock %d)\n", what, frames, nbits );
}

static int line( void )
{
	if( host_drives )
		return host_level;
	if( target_drives )
		return target_level;
	return 1; // pull-up
}

static uint32_t field( int first, int count )
{
	uint32_t v = 0;
	for( int i = 0; i < count; i++ )
		v = ( v << 1 ) | (uint32_t)bits[first + i];
	return v;
}

static int parity_of( int first, int count )
{
	int p = 0;
	for( int i = 0; i < count; i++ )
		p ^= bits[first + i];
	return p;
}

static uint32_t reg_read( unsigned addr )
{
	switch( addr )
	{
	case DM_STATUS: // version 2, authenticated, halted if haltreq is set, else running
		return ( regs[DM_CONTROL] & 0x80000000u ) ? 0x00000382u : 0x00000c82u;
	case DM_ABSTRACTCS: // never busy, no error
		return regs[DM_ABSTRACTCS] & ~( ( 1u << 12 ) | ( 7u << 8 ) );
	case DM_CHIPID:
		return SIM_CHIP_ID;
	default:
		return regs[addr & 0x7f];
	}
}

static uint32_t mem_read32( uint32_t addr )
{
	switch( addr )
	{
	case 0x4002201c: return 0;          // FLASH_OBR: no read protection
	case 0x40022020: return 0xffffffffu; // FLASH_WRPR: no write protection
	default: return 0;
	}
}

// Runs the program buffer until an ebreak. Only the loads minichlink uses to read memory are known.
static void run_progbuf( void )
{
	const uint8_t * p = (const uint8_t *)&regs[DM_PROGBUF0];
	for( unsigned off = 0; off + 2 <= 8 * 4; )
	{
		uint32_t insn = (uint32_t)p[off] | ( (uint32_t)p[off + 1] << 8 );
		if( ( insn & 3 ) != 3 )
		{
			off += 2;
			if( insn == 0x9002 ) // c.ebreak
				return;
			if( insn == 0x4000 ) // c.lw x8, 0(x8)
			{
				x8 = mem_read32( x8 );
				continue;
			}
		}
		else
		{
			insn |= ( (uint32_t)p[off + 2] << 16 ) | ( (uint32_t)p[off + 3] << 24 );
			off += 4;
			if( insn == 0x00100073 ) // ebreak
				return;
			if( insn == 0x00042403 ) // lw x8, 0(x8)
			{
				x8 = mem_read32( x8 );
				continue;
			}
			if( insn == 0x00040403 ) // lb x8, 0(x8)
			{
				x8 = (uint32_t)(int32_t)(int8_t)( mem_read32( x8 & ~3u ) >> ( 8 * ( x8 & 3 ) ) );
				continue;
			}
		}
		unsupported++;
		return;
	}
}

// Abstract command: access-register commands for x8 (regno 0x1008) and marchid (CSR 0xf12),
// optionally followed by running the program buffer.
static void run_command( uint32_t cmd )
{
	if( ( cmd >> 24 ) != 0 )
	{
		unsupported++;
		return;
	}
	unsigned regno = cmd & 0xffff;
	int transfer = ( cmd >> 17 ) & 1, write = ( cmd >> 16 ) & 1, postexec = ( cmd >> 18 ) & 1;
	if( transfer )
	{
		if( regno == 0x1008 && write )
			x8 = regs[DM_DATA0];
		else if( regno == 0x1008 )
			regs[DM_DATA0] = x8;
		else if( regno == 0xf12 && !write )
			regs[DM_DATA0] = SIM_MARCHID;
		else
			unsupported++;
	}
	if( postexec )
		run_progbuf();
}

static void end_frame( void )
{
	frames++;
	if( nbits != FRAME_CLOCKS )
	{
		error( "frame does not have 53 clocks" );
		return;
	}
	unsigned addr = field( 0, 7 );
	int write = bits[7];
	if( bits[8] != parity_of( 0, 8 ) )
		error( "header parity" );
	if( bits[12] != 0 || bits[13] != 0 )
		error( "clocks 12-13 are not 0, 0" );
	if( bits[50] != 1 || bits[51] != 0 || bits[52] != 0 )
		error( "closing clocks are not 1, 0, 0" );
	if( write )
	{
		writes++;
		if( bits[46] != parity_of( 14, 32 ) )
		{
			error( "write data parity" );
		}
		else
		{
			regs[addr] = field( 14, 32 );
			if( addr == DM_COMMAND )
				run_command( regs[addr] );
		}
	}
	else
	{
		reads++;
		if( field( 14, 32 ) != read_value )
			error( "read data on the wire differs from the register" );
	}
}

// The line level just changed while SWCLK is high. by_host says whether the host caused it.
static void level_change_with_clock_high( int old_level, int new_level, int by_host )
{
	if( !by_host )
		return; // the target updating its data bit after a rising edge
	if( !in_frame )
	{
		if( old_level && !new_level )
		{
			in_frame = 1;
			nbits = 0;
			is_read = 0;
			target_drives = 0;
		}
		return;
	}
	if( !old_level && new_level && nbits == FRAME_CLOCKS )
	{
		in_frame = 0;
		target_drives = 0;
		end_frame();
		return;
	}
	error( old_level ? "host pulled SWDIO low while SWCLK was high (START inside a frame)"
	                 : "SWDIO rose while SWCLK was high (STOP inside a frame)" );
}

static void rising_edge( void )
{
	if( !in_frame )
		return;
	if( host_drives && target_drives )
		error( "host and target both drive SWDIO on a clock edge" );
	if( nbits >= FRAME_CLOCKS + 8 )
	{
		error( "too many clocks in a frame" );
		in_frame = 0;
		return;
	}
	int k = nbits;
	bits[nbits++] = line();
	if( k == 7 && !bits[7] )
	{
		is_read = 1;
		read_value = reg_read( field( 0, 7 ) );
	}
	// The target presents bit k+1 now, while SWCLK is high.
	int next = k + 1;
	int old = line();
	if( is_read && next >= 14 && next <= 46 )
	{
		target_drives = 1;
		target_level = next == 46 ? __builtin_parity( read_value ) : (int)( ( read_value >> ( 45 - next ) ) & 1 );
	}
	else
	{
		target_drives = 0;
	}
	if( host_drives && target_drives && host_level != target_level )
		overlaps++;
	if( line() != old )
		level_change_with_clock_high( old, line(), 0 );
}

static void host_change( int drives, int level )
{
	int old = line();
	int was_driving = host_drives;
	host_drives = drives;
	host_level = level;
	if( host_drives && target_drives && host_level != target_level )
		overlaps++;
	if( !clk )
		return;
	if( line() != old )
		level_change_with_clock_high( old, line(), 1 );
	else if( in_frame && was_driving != host_drives )
		error( "host switched SWDIO direction while SWCLK was high" );
}

int pins_open( const struct pins_config * cfg )
{
	(void)cfg;
	memset( regs, 0, sizeof( regs ) );
	x8 = 0;
	fprintf( stderr, "sim: simulated RVSWD target\n" );
	return 0;
}

void pins_close( void ) {}

void pins_idle( void )
{
	pins_swclk( 1 );
	pins_swdio_drive( 1 );
}

void pins_release_all( void )
{
	pins_swdio_release();
	clk = 0;
	fprintf( stderr, "sim: frames=%u reads=%u writes=%u errors=%u turnaround-overlaps=%u unsupported-commands=%u\n",
		frames, reads, writes, errors, overlaps, unsupported );
}

void pins_swclk( int high )
{
	high = !!high;
	if( high == clk )
		return;
	clk = high;
	if( high )
		rising_edge();
}

void pins_swdio_drive( int high )
{
	high = !!high;
	if( host_drives && host_level == high )
		return;
	host_change( 1, high );
}

void pins_swdio_release( void )
{
	if( !host_drives )
		return;
	host_change( 0, host_level );
}

int pins_swdio_read( void )
{
	if( host_drives )
		error( "host sampled SWDIO while driving it" );
	if( clk )
		error( "host sampled SWDIO while SWCLK was high" );
	return line();
}

int pins_failed( void ) { return failed; }

void pins_delay_ns( uint32_t ns ) { (void)ns; }
