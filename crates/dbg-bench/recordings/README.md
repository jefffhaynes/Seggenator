# Recordings from real boards

Each `NAME.dbgrec` here is the CMSIS-DAP traffic of one engine session on a real board,
and `NAME.json` holds the script that session ran and the result each step must give.
`cargo test -p dbg-bench` replays all of them (see `tests/replay.rs`), so the engine is
checked against real hardware without the hardware. None are checked in yet, so until the
first one is, the replay test checks nothing and says so in its output.

To add some, run the bench on a board with probe-rs installed and copy the files from the
record directory into a subdirectory-free name here, such as `stm32f407-disco-reads.dbgrec`
and `stm32f407-disco-reads.json`:

```text
cargo run -p dbg-bench -- --list
cargo run -p dbg-bench -- --probe <id> --probe-rs-chip STM32F407VGTx \
    --image firmware.elf --record /tmp/bench
```

Expected reads come from probe-rs when it agreed with the engine. When they disagreed, the
expectation is what probe-rs read, so the replay fails until the engine is fixed.
