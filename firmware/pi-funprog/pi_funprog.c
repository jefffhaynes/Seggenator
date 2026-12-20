// pi-funprog: a funprog programmer for minichlink that runs on a Raspberry Pi, or any Linux board
// with GPIO, and bit-bangs WCH's two-wire RVSWD debug protocol on two GPIO lines. It is meant for
// programming WCH RISC-V parts such as the CH32V305 without a WCH-LinkE.
//
// minichlink (ch32fun) already drives "funprog" programmers over a serial port: ESP32 and Arduino
// boards running the shared programmer core in ch32fun/minichlink/funprog. pi-funprog runs that same
// core as a Linux process and offers minichlink a pseudo-terminal in place of the USB serial port.
// minichlink needs one small patch for that (minichlink-pty.patch): it pulses DTR to reset the
// programmer, and a pseudo-terminal has no DTR line.
//
// Serial protocol, as the other funprog ports implement it: on connection the programmer sends '!'
// and its programmer-type byte. Then each request is a 2-byte big-endian length and that many
// command bytes, and each reply is a 2-byte big-endian length and that many reply bytes.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <getopt.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#include "funprog_config.h"
#include "funprog_port.h"
#include "funprog_rvswdio.h"
#include "bitbang_rvswdio.h"
#include "funprog_logic.h"

// 2-byte length plus minichlink's 264-byte command buffer, with slack; the same size as the
// ATmega and ESP32 ports.
#define PACKET_BUFFER_SIZE 268

// Default lines: header pins 18 (GPIO24) and 16 (GPIO23), next to a ground on pin 20.
#define DEFAULT_SWDIO 24
#define DEFAULT_SWCLK 23

static volatile sig_atomic_t stop_requested;

static void on_signal( int sig )
{
	(void)sig;
	stop_requested = 1;
}

static void sleep_ms( unsigned ms )
{
	struct timespec ts = { (time_t)( ms / 1000u ), (long)( ms % 1000u ) * 1000000L };
	nanosleep( &ts, NULL );
}

// Returns 0 once len bytes have been read, or -1 when the client closed the port or a stop signal
// arrived.
static int read_exact( int fd, uint8_t * buf, size_t len )
{
	size_t got = 0;
	while( got < len )
	{
		ssize_t r = read( fd, buf + got, len - got );
		if( r > 0 )
		{
			got += (size_t)r;
			continue;
		}
		if( r < 0 && errno == EINTR && !stop_requested )
			continue;
		return -1; // EIO: no process has the slave side open any more
	}
	return 0;
}

static int write_all( int fd, const uint8_t * buf, size_t len )
{
	size_t done = 0;
	while( done < len )
	{
		ssize_t r = write( fd, buf + done, len - done );
		if( r > 0 )
		{
			done += (size_t)r;
			continue;
		}
		if( r < 0 && errno == EINTR && !stop_requested )
			continue;
		return -1;
	}
	return 0;
}

// Creates the pseudo-terminal and puts its slave side in raw mode, so bytes pass through unchanged.
// Opening and closing the slave once also makes the master report POLLHUP until a client opens it.
static int open_pty( char * slave_name, size_t slave_name_size )
{
	int master = posix_openpt( O_RDWR | O_NOCTTY | O_CLOEXEC );
	if( master < 0 || grantpt( master ) || unlockpt( master ) || ptsname_r( master, slave_name, slave_name_size ) )
	{
		perror( "pi-funprog: pseudo-terminal" );
		return -1;
	}
	int s = open( slave_name, O_RDWR | O_NOCTTY | O_CLOEXEC );
	if( s < 0 )
	{
		perror( "pi-funprog: open pseudo-terminal slave" );
		return -1;
	}
	struct termios t;
	if( tcgetattr( s, &t ) == 0 )
	{
		cfmakeraw( &t );
		tcsetattr( s, TCSANOW, &t );
	}
	close( s );
	return master;
}

// Points link_path at the pseudo-terminal, replacing an older symbolic link but never a real file.
static int make_link( const char * link_path, const char * target )
{
	struct stat st;
	if( lstat( link_path, &st ) == 0 )
	{
		if( !S_ISLNK( st.st_mode ) )
		{
			fprintf( stderr, "pi-funprog: %s exists and is not a symbolic link; not replacing it\n", link_path );
			return -1;
		}
		unlink( link_path );
	}
	if( symlink( target, link_path ) )
	{
		perror( "pi-funprog: symlink" );
		return -1;
	}
	return 0;
}

// Blocks until a client opens the slave side. Returns 0, or -1 on a stop signal.
static int wait_for_client( int master )
{
	while( !stop_requested )
	{
		struct pollfd p = { master, POLLIN, 0 };
		int r = poll( &p, 1, 100 );
		if( r < 0 )
		{
			if( errno == EINTR )
				continue;
			perror( "pi-funprog: poll" );
			return -1;
		}
		if( r == 0 || !( p.revents & POLLHUP ) )
			return 0;
		sleep_ms( 20 );
	}
	return -1;
}

// Serves one minichlink run, from the moment it opens the port until it closes it.
static void serve( int master )
{
	static uint8_t in[PACKET_BUFFER_SIZE];
	static uint8_t out[PACKET_BUFFER_SIZE];

	// minichlink sets raw mode, tries a DTR reset and flushes its receive buffer before it waits for
	// the greeting; a greeting sent before that flush would be discarded.
	sleep_ms( 250 );

	// A microcontroller programmer is reset by DTR at the start of every run; start from the same
	// clean state.
	memset( &state, 0, sizeof( state ) );
	programmer_mode = 0;

	const uint8_t hello[2] = { '!', PROGRAMMER_TYPE };
	if( write_all( master, hello, sizeof( hello ) ) )
		return;
	fprintf( stderr, "pi-funprog: minichlink connected\n" );

	while( !stop_requested )
	{
		if( read_exact( master, in, 2 ) )
			break;
		unsigned len = ( (unsigned)in[0] << 8 ) | in[1];
		if( len > sizeof( in ) - 2 )
		{
			fprintf( stderr, "pi-funprog: %u-byte request is larger than the %u-byte buffer; ignoring it\n",
				len, (unsigned)( sizeof( in ) - 2 ) );
			while( len && !read_exact( master, in, 1 ) )
				len--;
			if( len )
				break;
			const uint8_t empty[2] = { 0, 0 };
			if( write_all( master, empty, sizeof( empty ) ) )
				break;
			continue;
		}
		if( read_exact( master, in + 2, len ) )
			break;
		unsigned n = HandleCommandBuffer( in + 2, len, out + 2, sizeof( out ) - 2 );
		out[0] = (uint8_t)( n >> 8 );
		out[1] = (uint8_t)n;
		if( write_all( master, out, n + 2 ) )
			break;
	}

	pins_release_all();
	fprintf( stderr, "pi-funprog: minichlink disconnected\n" );
	if( pins_failed() )
		fprintf( stderr, "pi-funprog: a GPIO operation failed during this run; see the first error above\n" );
}

static void usage( FILE * f )
{
	fprintf( f,
		"Usage: pi-funprog [options]\n"
		"Bit-bangs WCH RVSWD on two GPIO lines and serves minichlink on a pseudo-terminal:\n"
		"  minichlink -C funprog -c s:<pseudo-terminal> ...\n"
		"\n"
		"  --swdio N            GPIO line for SWDIO (default %d, header pin 18)\n"
		"  --swclk N            GPIO line for SWCLK (default %d, header pin 16)\n"
		"  --chip PATH          GPIO character device (default: the 40-pin header's controller)\n"
		"  --no-pull-up         do not enable the internal pull-up on SWDIO\n"
		"  --half-period-ns N   extra half clock period in ns at full speed (default %u)\n"
		"  --link PATH          also create a symbolic link at PATH to the pseudo-terminal\n"
		"  -h, --help           this text\n",
		DEFAULT_SWDIO, DEFAULT_SWCLK, (unsigned)rvswd_half_period_ns );
}

int main( int argc, char ** argv )
{
	struct pins_config cfg = { NULL, DEFAULT_SWDIO, DEFAULT_SWCLK, 1 };
	const char * link_path = NULL;

	enum { OPT_SWDIO = 256, OPT_SWCLK, OPT_CHIP, OPT_NO_PULL_UP, OPT_HALF_PERIOD, OPT_LINK };
	static const struct option options[] = {
		{ "swdio", required_argument, NULL, OPT_SWDIO },
		{ "swclk", required_argument, NULL, OPT_SWCLK },
		{ "chip", required_argument, NULL, OPT_CHIP },
		{ "no-pull-up", no_argument, NULL, OPT_NO_PULL_UP },
		{ "half-period-ns", required_argument, NULL, OPT_HALF_PERIOD },
		{ "link", required_argument, NULL, OPT_LINK },
		{ "help", no_argument, NULL, 'h' },
		{ NULL, 0, NULL, 0 },
	};
	int c;
	while( ( c = getopt_long( argc, argv, "h", options, NULL ) ) != -1 )
	{
		switch( c )
		{
		case OPT_SWDIO: cfg.swdio = (unsigned)strtoul( optarg, NULL, 0 ); break;
		case OPT_SWCLK: cfg.swclk = (unsigned)strtoul( optarg, NULL, 0 ); break;
		case OPT_CHIP: cfg.chip_path = optarg; break;
		case OPT_NO_PULL_UP: cfg.swdio_pull_up = 0; break;
		case OPT_HALF_PERIOD: rvswd_half_period_ns = (uint32_t)strtoul( optarg, NULL, 0 ); break;
		case OPT_LINK: link_path = optarg; break;
		case 'h': usage( stdout ); return 0;
		default: usage( stderr ); return 2;
		}
	}
	if( optind != argc || cfg.swdio == cfg.swclk )
	{
		usage( stderr );
		return 2;
	}

	struct sigaction sa;
	memset( &sa, 0, sizeof( sa ) );
	sa.sa_handler = on_signal; // no SA_RESTART: blocking reads must return so the process can exit
	sigaction( SIGINT, &sa, NULL );
	sigaction( SIGTERM, &sa, NULL );
	signal( SIGPIPE, SIG_IGN );

	if( pins_open( &cfg ) )
		return 1;

	char slave_name[128];
	int master = open_pty( slave_name, sizeof( slave_name ) );
	if( master < 0 || ( link_path && make_link( link_path, slave_name ) ) )
	{
		pins_close();
		return 1;
	}
	const char * port = link_path ? link_path : slave_name;
	printf( "%s\n", port );
	fflush( stdout );
	fprintf( stderr, "pi-funprog: ready; run  minichlink -C funprog -c s:%s ...\n", port );

	while( !stop_requested && wait_for_client( master ) == 0 )
		serve( master );

	pins_release_all();
	pins_close();
	if( link_path )
		unlink( link_path );
	close( master );
	return 0;
}
