// rvswd_pins.h on Linux, through the GPIO character device (uAPI v2, Linux 5.10 and later).
// Works on any Raspberry Pi model and on other single-board computers, without root as long as the
// user can open /dev/gpiochipN (Raspberry Pi OS: the gpio group).
//
// SWDIO and SWCLK are requested separately: reconfiguring a request sets every output in it, so
// switching SWDIO between input and output must not touch SWCLK.
#define _GNU_SOURCE
#include "rvswd_pins.h"

#include <errno.h>
#include <fcntl.h>
#include <linux/gpio.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>

enum dir { DIR_UNKNOWN, DIR_IN, DIR_OUT };

struct line
{
	int fd;
	enum dir dir;
	int level; // last level driven, valid while dir == DIR_OUT
	int bias_pull_up;
};

static struct line swdio = { -1, DIR_UNKNOWN, 0, 0 };
static struct line swclk = { -1, DIR_UNKNOWN, 0, 0 };
static int failed;

static void fail( const char * what )
{
	if( !failed )
		fprintf( stderr, "pi-funprog: %s: %s\n", what, strerror( errno ) );
	failed = 1;
}

static uint64_t line_flags( const struct line * l, enum dir dir )
{
	uint64_t flags = dir == DIR_OUT ? GPIO_V2_LINE_FLAG_OUTPUT : GPIO_V2_LINE_FLAG_INPUT;
	if( l->bias_pull_up )
		flags |= GPIO_V2_LINE_FLAG_BIAS_PULL_UP;
	return flags;
}

static void fill_config( struct gpio_v2_line_config * cfg, const struct line * l, enum dir dir, int level )
{
	memset( cfg, 0, sizeof( *cfg ) );
	cfg->flags = line_flags( l, dir );
	if( dir == DIR_OUT )
	{
		// Direction and level change in one call, so the line never drives a stale level.
		cfg->num_attrs = 1;
		cfg->attrs[0].attr.id = GPIO_V2_LINE_ATTR_ID_OUTPUT_VALUES;
		cfg->attrs[0].attr.values = level ? 1 : 0;
		cfg->attrs[0].mask = 1;
	}
}

static int request_line( int chip_fd, unsigned offset, const char * consumer, struct line * l, int pull_up )
{
	struct gpio_v2_line_request req;
	memset( &req, 0, sizeof( req ) );
	req.offsets[0] = offset;
	req.num_lines = 1;
	snprintf( req.consumer, sizeof( req.consumer ), "%s", consumer );
	l->bias_pull_up = pull_up;
	fill_config( &req.config, l, DIR_IN, 0 );
	if( ioctl( chip_fd, GPIO_V2_GET_LINE_IOCTL, &req ) < 0 )
	{
		fprintf( stderr, "pi-funprog: cannot claim GPIO line %u for %s: %s\n", offset, consumer, strerror( errno ) );
		return -1;
	}
	l->fd = req.fd;
	l->dir = DIR_IN;
	return 0;
}

static void set_dir( struct line * l, enum dir dir, int level )
{
	struct gpio_v2_line_config cfg;
	fill_config( &cfg, l, dir, level );
	if( ioctl( l->fd, GPIO_V2_LINE_SET_CONFIG_IOCTL, &cfg ) < 0 )
		fail( "GPIO reconfigure" );
	l->dir = dir;
	l->level = level;
}

static void drive( struct line * l, int level )
{
	level = !!level;
	if( l->dir != DIR_OUT )
	{
		set_dir( l, DIR_OUT, level );
		return;
	}
	if( l->level == level )
		return;
	struct gpio_v2_line_values v = { .bits = (uint64_t)level, .mask = 1 };
	if( ioctl( l->fd, GPIO_V2_LINE_SET_VALUES_IOCTL, &v ) < 0 )
		fail( "GPIO write" );
	l->level = level;
}

static void release( struct line * l )
{
	if( l->dir != DIR_IN )
		set_dir( l, DIR_IN, 0 );
}

// The 40-pin header's GPIO controller, by label: Raspberry Pi 5 (RP1), Pi 4/400 (BCM2711), and
// Pi 1-3 and Zero (BCM2835 driver). Returns a path in a static buffer, or NULL.
static const char * find_header_chip( void )
{
	static const char * labels[] = { "pinctrl-rp1", "pinctrl-bcm2711", "pinctrl-bcm2835" };
	static char path[32];
	for( unsigned want = 0; want < sizeof( labels ) / sizeof( labels[0] ); want++ )
	{
		for( int n = 0; n < 16; n++ )
		{
			char p[32];
			snprintf( p, sizeof( p ), "/dev/gpiochip%d", n );
			int fd = open( p, O_RDWR | O_CLOEXEC );
			if( fd < 0 )
				continue;
			struct gpiochip_info info;
			memset( &info, 0, sizeof( info ) );
			int ok = ioctl( fd, GPIO_GET_CHIPINFO_IOCTL, &info ) == 0;
			close( fd );
			if( ok && strncmp( info.label, labels[want], strlen( labels[want] ) ) == 0 )
			{
				snprintf( path, sizeof( path ), "%s", p );
				return path;
			}
		}
	}
	return NULL;
}

int pins_open( const struct pins_config * cfg )
{
	const char * path = cfg->chip_path;
	if( !path )
	{
		path = find_header_chip();
		if( !path )
		{
			fprintf( stderr, "pi-funprog: no Raspberry Pi GPIO controller found; name one with --chip /dev/gpiochipN\n" );
			return -1;
		}
	}
	int chip = open( path, O_RDWR | O_CLOEXEC );
	if( chip < 0 )
	{
		fprintf( stderr, "pi-funprog: cannot open %s: %s (is your user in the gpio group?)\n", path, strerror( errno ) );
		return -1;
	}
	int r = request_line( chip, cfg->swdio, "pi-funprog SWDIO", &swdio, cfg->swdio_pull_up );
	if( r == 0 )
		r = request_line( chip, cfg->swclk, "pi-funprog SWCLK", &swclk, 0 );
	close( chip ); // line requests keep their own file descriptors
	if( r != 0 )
	{
		pins_close();
		return -1;
	}
	fprintf( stderr, "pi-funprog: %s, SWDIO = line %u%s, SWCLK = line %u\n", path, cfg->swdio,
		cfg->swdio_pull_up ? " (pull-up on)" : "", cfg->swclk );
	return 0;
}

void pins_close( void )
{
	if( swdio.fd >= 0 )
		close( swdio.fd );
	if( swclk.fd >= 0 )
		close( swclk.fd );
	swdio.fd = swclk.fd = -1;
	swdio.dir = swclk.dir = DIR_UNKNOWN;
}

void pins_idle( void )
{
	drive( &swclk, 1 );
	drive( &swdio, 1 );
}

void pins_release_all( void )
{
	release( &swdio );
	release( &swclk );
}

void pins_swclk( int high ) { drive( &swclk, high ); }
void pins_swdio_drive( int high ) { drive( &swdio, high ); }
void pins_swdio_release( void ) { release( &swdio ); }

int pins_swdio_read( void )
{
	struct gpio_v2_line_values v = { .bits = 0, .mask = 1 };
	if( ioctl( swdio.fd, GPIO_V2_LINE_GET_VALUES_IOCTL, &v ) < 0 )
	{
		fail( "GPIO read" );
		return 1;
	}
	return (int)( v.bits & 1 );
}

int pins_failed( void ) { return failed; }

void pins_delay_ns( uint32_t ns )
{
	if( ns == 0 )
		return;
	struct timespec start, now;
	clock_gettime( CLOCK_MONOTONIC, &start );
	do
	{
		clock_gettime( CLOCK_MONOTONIC, &now );
	} while( (uint64_t)( now.tv_sec - start.tv_sec ) * 1000000000u + (uint64_t)now.tv_nsec - (uint64_t)start.tv_nsec < ns );
}
