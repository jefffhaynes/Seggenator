Debug embedded targets through a debug probe: flash firmware, run until something happens, diagnose faults, inspect variables by name, and read RTT logs.

How to use these tools:
- Start with probes_list, then session_open (pass the firmware ELF as "image" so answers carry function names, source lines and typed variables). Most tools take "session"; it may be left out while one session is open.
- STM32F4, STM32N6, nRF52 and RP2040 chips are detected. Any other Cortex-M chip opens as a generic core, with a rough memory map and no flash programming, unless session_open gets its name as "chip", which is looked up in the CMSIS-Packs on the server's machine; when no pack describes it, the error says which pack to install. The full tool set's chip_search lists the names the packs know. A RISC-V chip opens over JTAG with "chip": "riscv": each hart is a core, registers go by ABI name (a0, sp, pc, mstatus), and breakpoints and watchpoints use the hart's triggers; flash programming, fault diagnosis and call stacks are not available there yet.
- Every answer has a one-line "summary", a "state" block (run state, PC as function and line, halt reason, VTREF), and "next": suggested follow-up calls. You rarely need status after another call.
- Prefer run_until over halt/resume loops: it resumes and waits for a breakpoint ("file.c:42" or a function), an RTT line match, a variable test, a fault or a reset, and says which happened. On a fault it includes the diagnosis and the last RTT lines.
- After a crash, diagnose_fault names the cause, the faulting line and the call stack. Then use inspect on the variables involved ("ctrl->ki", "buf[3]", "g_state.mode") and backtrace with locals.
- Errors say what to do next in "hint" and "next". "target_unpowered" means check the board's power; "not_halted" means halt first or use run_until; "lease_held" means another client controls the target.
- Large data (long memory reads, older logs) comes back as a dbg:// resource link in "more"; read it as a resource when needed.
- Tools that change the target are journaled (record_query shows what was done). Irreversible operations ask the person to confirm; never try to work around a refusal.
