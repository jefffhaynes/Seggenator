# Builds pi-funprog and a minichlink that can talk to it; see README.md.
#
#   make            pi-funprog, minichlink and LICENSE-ch32fun (fetches ch32fun the first time)
#   make test       end-to-end test against a simulated target, no hardware needed
#   make images     probe-hs-boot.bin and probe-hs.bin from the firmware crates (needs Rust)

CH32FUN_URL ?= https://github.com/cnlohr/ch32fun.git
# The ch32fun commit pi-funprog was written and tested against. Its funprog core is compiled into
# pi-funprog, and minichlink-pty.patch applies to its minichlink.
CH32FUN_REV ?= ea8b51574c3a09bee56667cc07f9f6cfd9f1f204
CH32FUN ?= ch32fun
READY := $(CH32FUN)/.pi-funprog-ready

CFLAGS ?= -O2 -g
CFLAGS += -Wall -Wextra -Wno-unused-function -Wno-unused-parameter -Wno-sign-compare
# Warnings raised inside ch32fun's funprog headers.
CFLAGS += -Wno-unused-label -Wno-unused-but-set-variable
CPPFLAGS += -I. -I$(CH32FUN)/minichlink/funprog
HEADERS := funprog_config.h funprog_port.h bitbang_rvswdio.h rvswd_pins.h

all: pi-funprog minichlink LICENSE-ch32fun

# A shallow, sparse clone into a new directory: minichlink needs its own directory and
# ch32fun/ch32fun.h. To fetch again (for example after changing CH32FUN_REV), delete the directory.
$(READY):
	@if [ -e "$(CH32FUN)" ]; then \
		echo "$(CH32FUN) exists but was not fully fetched by this Makefile; delete it and run make again" >&2; \
		exit 1; \
	fi
	git init -q "$(CH32FUN)"
	git -C "$(CH32FUN)" remote add origin "$(CH32FUN_URL)"
	git -C "$(CH32FUN)" sparse-checkout set minichlink ch32fun
	git -C "$(CH32FUN)" fetch -q --depth 1 origin "$(CH32FUN_REV)"
	git -C "$(CH32FUN)" checkout -q FETCH_HEAD
	git -C "$(CH32FUN)" apply "$(CURDIR)/minichlink-pty.patch"
	touch "$@"

pi-funprog: pi_funprog.c gpio_chardev.c $(HEADERS) $(READY)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ pi_funprog.c gpio_chardev.c

pi-funprog-sim: pi_funprog.c test/sim_pins.c $(HEADERS) $(READY)
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ pi_funprog.c test/sim_pins.c

minichlink: $(READY)
	$(MAKE) -C "$(CH32FUN)/minichlink" minichlink
	cp "$(CH32FUN)/minichlink/minichlink" $@

# ch32fun's MIT license. pi-funprog and minichlink are built from ch32fun's code, so copies
# of them carry this file.
LICENSE-ch32fun: $(READY)
	cp "$(CH32FUN)/LICENSE" $@

test: pi-funprog-sim minichlink
	./test/run.sh

# Raw binary images for minichlink -w, made with the llvm-objcopy that the crates'
# rust-toolchain.toml installs (llvm-tools component).
images:
	cd ../probe-hs-boot && cargo build --release
	cd ../probe-hs && cargo build --release
	cd ../probe-hs && \
		objcopy="$$(rustc --print sysroot)/lib/rustlib/$$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy" && \
		"$$objcopy" -O binary ../probe-hs-boot/target/riscv32imafc-unknown-none-elf/release/probe-hs-boot "$(CURDIR)/probe-hs-boot.bin" && \
		"$$objcopy" -O binary target/riscv32imafc-unknown-none-elf/release/probe-hs "$(CURDIR)/probe-hs.bin"
	ls -l probe-hs-boot.bin probe-hs.bin

clean:
	rm -f pi-funprog pi-funprog-sim minichlink LICENSE-ch32fun probe-hs-boot.bin probe-hs.bin

.PHONY: all test images clean
