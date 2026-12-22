#!/usr/bin/env python3
"""Runs the RISC-V build of the fixture firmware in the Unicorn emulator and saves the
machine state as JSON.

The state is taken when the hart reaches ratio() with a zero divisor (RISC-V does not
trap on division by zero, so this is where a debugger would stop it): registers by ABI
name, and the bytes of RAM the firmware uses (data, bss and the stack). dseg-sym's tests
unwind and decode variables from it.

Needs `pip install unicorn pyelftools`. Run from this directory after build.sh, as
`snapshot-riscv.py firmware-riscv.elf snapshot-riscv.json`.
"""

import json
import sys

from elftools.elf.elffile import ELFFile
from unicorn import UC_ARCH_RISCV, UC_HOOK_CODE, UC_MODE_RISCV32, Uc
from unicorn.riscv_const import UC_RISCV_REG_PC, UC_RISCV_REG_X1

RAM = 0x2000_0000
RAM_SIZE = 0x2_0000
ABI_NAMES = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3",
    "a4", "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11",
    "t3", "t4", "t5", "t6",
]

elf_path, out_path = sys.argv[1], sys.argv[2]

with open(elf_path, "rb") as f:
    elf = ELFFile(f)
    segments = [
        (s["p_paddr"], s.data()) for s in elf.iter_segments() if s["p_type"] == "PT_LOAD" and s["p_filesz"]
    ]
    symbols = {s.name: s["st_value"] for s in elf.get_section_by_name(".symtab").iter_symbols()}

uc = Uc(UC_ARCH_RISCV, UC_MODE_RISCV32)
for base in sorted({address & ~0xFFFF for address, _ in segments if address < RAM}):
    uc.mem_map(base, 0x10_0000)
uc.mem_map(RAM, RAM_SIZE)
for address, data in segments:
    uc.mem_write(address, data)

ratio = symbols["ratio"]
state = {}


def on_code(uc, address, size, user_data):
    # a1 (x11) holds ratio()'s divisor.
    if address == ratio and uc.reg_read(UC_RISCV_REG_X1 + 10) == 0:
        state["pc"] = address
        uc.emu_stop()


uc.hook_add(UC_HOOK_CODE, on_code)
# Run until the hook stops it; no address ends the run, since _start is at 0.
uc.emu_start(symbols["_start"], 0xFFFF_FFFF, count=100_000)
assert state, "ratio() was never called with a zero divisor"

registers = {name: uc.reg_read(UC_RISCV_REG_X1 + i - 1) for i, name in enumerate(ABI_NAMES) if i}
registers["pc"] = uc.reg_read(UC_RISCV_REG_PC)

data_end = symbols["_ebss"]
stack_top = symbols["_estack"]
snapshot = {
    "description": f"{elf_path} stopped at the start of ratio() called with a zero divisor",
    "registers": {k: f"0x{v:08x}" for k, v in registers.items()},
    "memory": [
        {"address": f"0x{RAM:08x}", "hex": bytes(uc.mem_read(RAM, data_end - RAM)).hex()},
        {
            "address": f"0x{registers['sp']:08x}",
            "hex": bytes(uc.mem_read(registers["sp"], stack_top - registers["sp"])).hex(),
        },
    ],
}
with open(out_path, "w") as f:
    json.dump(snapshot, f, indent=2)
    f.write("\n")
print(json.dumps(snapshot["registers"]))
