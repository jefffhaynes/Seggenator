#!/usr/bin/env python3
"""Runs a fixture ELF in the Unicorn emulator and saves the machine state as JSON.

The state is taken when the core reaches ratio() with a zero divisor, the instruction that
faults: registers, and the bytes of RAM the firmware uses (data, bss and the stack). dseg-sym's
tests unwind and decode variables from it, so they exercise real compiler output on a real
stack without hardware.

Needs `pip install unicorn pyelftools`. Run from this directory after build.sh, as
`snapshot.py firmware.elf snapshot.json` and
`snapshot.py firmware-stm32f4.elf snapshot-stm32f4.json`.
"""

import json
import sys

from elftools.elf.elffile import ELFFile
from unicorn import UC_ARCH_ARM, UC_HOOK_CODE, UC_MODE_MCLASS, UC_MODE_THUMB, Uc
from unicorn.arm_const import (
    UC_ARM_REG_LR,
    UC_ARM_REG_PC,
    UC_ARM_REG_R0,
    UC_ARM_REG_R1,
    UC_ARM_REG_SP,
    UC_ARM_REG_XPSR,
)

RAM = 0x2000_0000
RAM_SIZE = 0x2_0000
SCS = 0xE000_E000

elf_path, out_path = sys.argv[1], sys.argv[2]

with open(elf_path, "rb") as f:
    elf = ELFFile(f)
    segments = [
        (s["p_paddr"], s.data()) for s in elf.iter_segments() if s["p_type"] == "PT_LOAD" and s["p_filesz"]
    ]
    symbols = {s.name: s["st_value"] for s in elf.get_section_by_name(".symtab").iter_symbols()}

uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
for base in sorted({address & ~0xFFFF for address, _ in segments if address < RAM}):
    uc.mem_map(base, 0x10_0000)
uc.mem_map(RAM, RAM_SIZE)
uc.mem_map(SCS, 0x1000)
for address, data in segments:
    uc.mem_write(address, data)

ratio = symbols["ratio"] & ~1
state = {}


def on_code(uc, address, size, user_data):
    if address == ratio and uc.reg_read(UC_ARM_REG_R1) == 0:
        state["pc"] = address
        uc.emu_stop()


uc.hook_add(UC_HOOK_CODE, on_code)
uc.reg_write(UC_ARM_REG_SP, symbols["_estack"])
uc.reg_write(UC_ARM_REG_LR, 0xFFFF_FFFF)
uc.emu_start(symbols["Reset_Handler"] | 1, 0, count=100_000)
assert state, "ratio() was never called with a zero divisor"

names = [f"r{i}" for i in range(13)] + ["sp", "lr", "pc"]
registers = {name: uc.reg_read(UC_ARM_REG_R0 + i) for i, name in enumerate(names[:13])}
registers["sp"] = uc.reg_read(UC_ARM_REG_SP)
registers["lr"] = uc.reg_read(UC_ARM_REG_LR)
registers["pc"] = uc.reg_read(UC_ARM_REG_PC)
registers["xpsr"] = uc.reg_read(UC_ARM_REG_XPSR) | (1 << 24)

data_end = symbols["_ebss"]
stack_top = symbols["_estack"]
snapshot = {
    "description": f"{elf_path} stopped at the sdiv in ratio() that divides by zero",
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
