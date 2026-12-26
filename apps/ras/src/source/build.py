"""Builds the C of a PlayStation program or BIOS and puts it into a copy of the original.

usage: python build.py <original> <directory of the C> <file to write>

The original is a PlayStation executable or a BIOS ROM: what is not C stays its own code. It needs
PSn00bSDK's compiler; on Windows that of a WSL distribution.
  PSN00BSDK    where it is (/opt/psn00bsdk)
  WSL_DISTRO   the distribution that has it (the default one)

Beside the file it writes: `.functions`, where each function is now, and `.state`, what became of
each function of the C (`used`, `room`: there was none for it, `read`: programs read its code).
"""
import os
import re
import shlex
import struct
import subprocess
import sys
from collections import Counter

import pack as packer

if len(sys.argv) != 4:
    sys.exit(__doc__)
original, src, out = [os.path.abspath(p) for p in sys.argv[1:]]
work = os.path.join(os.path.dirname(out), 'obj')
os.makedirs(work, exist_ok=True)
PREFIX = os.environ.get('PSN00BSDK', '/opt/psn00bsdk') + '/bin/mipsel-none-elf-'
FLAGS = ('-std=gnu17 -march=r3000 -mabi=32 -mno-abicalls -msoft-float -G0 -Os -ffreestanding -fno-builtin '
         '-ffunction-sections -fno-jump-tables -mno-check-zero-division -fno-toplevel-reorder -fno-inline '
         '-fno-delete-null-pointer-checks -fno-ipa-cp -fno-ipa-sra -fno-ipa-ra -fno-ipa-pure-const '
         '-fno-ipa-icf -fno-ipa-modref -fno-reorder-functions -w -g')


def tool(name):
    return shlex.quote(PREFIX + name)


def there(path):
    """The path as the compiler's side has it."""
    if os.name == 'nt':
        path = path.replace('\\', '/')
        path = '/mnt/' + path[0].lower() + path[2:]
    return path


def run(name, script):
    path = os.path.join(work, name)
    with open(path, 'w', newline='\n') as f:
        f.write(f'cd {shlex.quote(there(work))} || exit 1\n' + script)
    command = ['bash', there(path)]
    if os.name == 'nt':
        distro = os.environ.get('WSL_DISTRO')
        command = ['wsl'] + (['-d', distro] if distro else []) + ['--exec'] + command
    r = subprocess.run(command, capture_output=True, text=True, errors='replace', stdin=subprocess.DEVNULL)
    if r.returncode:
        lines = (r.stdout + r.stderr).splitlines()
        errors = [line for line in lines if re.search('error|undefined|truncated|overlap', line)]
        sys.exit('\n'.join((errors or lines)[:25]) or f'{command[0]} failed')
    return r.stdout


rom = open(original, 'rb').read()
program = rom[:8] == b'PS-X EXE'
known = {}
for line in open(os.path.join(src, 'functions.txt')):
    at, size, name = line.split()[:3]
    known[name] = (int(at, 16), int(size))
files = sorted(f[:-2] for f in os.listdir(src) if f.endswith('.c'))
texts = [open(os.path.join(src, f + '.c'), encoding='utf-8').read() for f in files]

if program:
    load, = struct.unpack_from('<I', rom, 0x18)
    packer.KEPT = ()
    packer.offset = lambda at: (at & 0x1fffffff) - (load & 0x1fffffff) + 0x800
    packer.address = lambda off: load + off - 0x800
    packer.segment = lambda at: 'program'
offset = packer.offset

# A compiler for each source at a time, as many as there are processors.
script = f'export CC={tool("gcc")} FLAGS={shlex.quote(FLAGS)} SRC={shlex.quote(there(src))}\n'
script += f'[ -x "$CC" ] || {{ echo "error: there is no compiler at $CC"; exit 1; }}\n'
script += 'printf "%s\\n" ' + ' '.join(files) + ' | xargs -P "$(nproc)" -I{} bash -c \'"$CC" $FLAGS -c "$SRC/{}.c" -o {}.o\' || exit 1\n'
script += f'{tool("nm")} -S --defined-only ' + ' '.join(f + '.o' for f in files)
every = {}
for line in run('compile.sh', script).splitlines():
    m = re.match(r'[0-9a-f]+ ([0-9a-f]+) T (\w+)', line)
    if m:
        every[m.group(2)] = int(m.group(1), 16)

read = set()
if not program and 'ChangeClearPad' in known:
    entries = {'B0:5B': known['ChangeClearPad'][0], 'A0:9D': struct.unpack_from('<I', rom, 0x4300 + 4 * 0x9d)[0]}
    read = packer.patched(known, entries)
sizes = {n: s for n, s in every.items() if n not in read}


def calls(name, code):
    """The calls and jumps in the machine code of a function: where each is, and to where."""
    at, size = known[name]
    for n in range(0, size, 4):
        w, = struct.unpack_from('<I', code, offset(at + n))
        if w >> 26 in (2, 3):
            yield at + n, (at & 0xf0000000) | (w & 0x3ffffff) << 2


def lead(code, moved):
    """The calls of the functions that stay go to where the others are now."""
    for name in known:
        if name in places:
            continue
        for at, to in calls(name, code):
            if moved.get(to, to) != to:
                w, = struct.unpack_from('<I', code, offset(at))
                code[offset(at):offset(at) + 4] = struct.pack('<I', w & 0xfc000000 | moved[to] >> 2 & 0x3ffffff)


if program:
    places, stubs, held = packer.pack_program(known, sizes, rom, texts, calls)
else:
    places, stubs, _, held = packer.pack(known, sizes, rom, texts)

script = 'SECTIONS {\n'
for name, at in sorted(places.items(), key=lambda p: p[1]):
    script += f'  .text.{name} {at:#x} : {{ *(.text.{name}) }}\n'
script += '  .rest 0x00100000 : { *(.text .rodata* .data* .bss* COMMON) }\n'
script += '  /DISCARD/ : { *(.text.*) *(.reginfo) *(.MIPS.abiflags) *(.pdr) *(.comment) *(.gnu.attributes) }\n}\n'
# What is not C is called where the original has it.
script += ''.join(f'{n} = {at:#x};\n' for n, (at, _) in known.items() if n not in every)
stay = [n for n in every if n not in places]
with open(os.path.join(work, 'link.ld'), 'w', newline='\n') as f:
    f.write(script + ''.join(f'{n} = {known[n][0]:#x};\n' for n in stay))
with open(os.path.join(work, 'stay.txt'), 'w', newline='\n') as f:
    f.write(''.join(n + '\n' for n in stay))
script = 'set -e\n'
weaken = '--weaken-symbols=stay.txt' if stay else ''
script += ''.join(f'{tool("objcopy")} {weaken} {f}.o {f}.w.o\n' for f in files)
script += f'{tool("ld")} -T link.ld {" ".join(f + ".w.o" for f in files)} -o all.elf\n'
run('link.sh', script)

elf = open(os.path.join(work, 'all.elf'), 'rb').read()
(shoff,), (shentsize, shnum, shstr) = struct.unpack_from('<I', elf, 32), struct.unpack_from('<3H', elf, 46)
heads = [struct.unpack_from('<10I', elf, shoff + n * shentsize) for n in range(shnum)]
strings = elf[heads[shstr][4]:]
sections = {strings[h[0]:strings.index(b'\0', h[0])].decode(): h for h in heads}

new = bytearray(rom)
for name in places:
    at, was = known[name]
    new[offset(at):offset(at) + was] = struct.pack('<I', 0x0000000d) * (was // 4)
for name, at in places.items():
    head = sections['.text.' + name]
    assert head[3] == at and head[5] == sizes[name], (name, hex(head[3]), hex(at), head[5], sizes[name])
    new[offset(at):offset(at) + head[5]] = elf[head[4]:head[4] + head[5]]
if program:
    lead(new, {known[n][0]: at for n, at in places.items()})


def jump(first, at):
    new[offset(first):offset(first) + 8] = struct.pack('<2I', 0x08000000 | (at >> 2 & 0x3ffffff), 0)


for first, at in stubs.items():
    jump(first, at)
if program:
    # Code the program loads later may call any of them: where the old place is still free, a jump
    # is there too.
    for name, at in places.items():
        first, was = known[name]
        if first != at and first not in stubs and was >= 8 and new[offset(first):offset(first) + 8] == struct.pack('<2I', 13, 13):
            jump(first, at)
            stubs[first] = at
for at in packer.KEPT:
    new[offset(at):offset(at) + 4] = rom[offset(at):offset(at) + 4]
with open(out, 'wb') as f:
    f.write(new)

stem = os.path.splitext(out)[0]
at = {n: a for n, (a, _) in known.items()} | places
with open(stem + '.functions', 'w', newline='\n') as f:
    f.writelines(f'{a:#x} {n}\n' for n, a in sorted(at.items(), key=lambda p: p[1]))
    f.writelines(f'{a:#x}\n' for a in sorted(set(stubs) - set(at.values())))
with open(stem + '.state', 'w', newline='\n') as f:
    f.writelines(f'{n} {s} {"used" if n in places else "read" if n in read else "room"}\n' for n, s in every.items())
print(f'{len(places)} of {len(known)} functions are from the C, {len(read)} stay because programs read them, '
      f'{len(every) - len(places) - len(read)} have no room: {out}')
