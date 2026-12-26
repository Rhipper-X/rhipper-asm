"""A program of the PlayStation 2's main processor, from C back into its own file.

ee.py build DIR ELF OUT [ONLY]    DIR is what `ras emit ELF --out DIR` wrote. Compiles its C with
                                  the console's compiler and writes OUT, the ELF with the functions
                                  it could make again in the places of their machine code; with
                                  ONLY, a file of names, none but those.

The program has no relocations, so everything keeps its address. A function that fits goes where it
was; one that does not goes where others left room, and its old place jumps there. What the
console's compiler does not take, what needs the host's runtime and what takes arguments on the
stack stays as it was. DIR/console has the sources as they are compiled, DIR/report.json what
became of each function.

With EE_GROW, a number of bytes, the program may also get that much longer: the rest goes after its
end, which moves, and its heap starts that much later. OUT is then a larger file.

EE_GCC is the compiler's prefix, WSL_DISTRO the distribution it runs in (none: it runs here).
"""

import bisect
import collections
import json
import os
import re
import struct
import subprocess
import sys

PREFIX = os.environ.get('EE_GCC', '/usr/local/ps2dev/ee/bin/mips64r5900el-ps2-elf-')
DISTRO = os.environ.get('WSL_DISTRO')
GROW = int(os.environ.get('EE_GROW', '0'), 0)
FLAGS = ('-mabi=eabi -mno-abicalls -mgp64 -mlong32 -msingle-float -mno-check-zero-division -G0 -ffreestanding -fwrapv -fno-strict-aliasing -fno-builtin '
         # A function that stays as it was takes the place of its C: no other may count on what the
         # compiler saw in that, the registers it leaves alone or that it is another's twin.
         '-fno-ipa-ra -fno-ipa-icf -fno-ipa-cp -fno-ipa-sra -fno-ipa-pure-const -fno-ipa-modref -fno-inline '
         '-fno-toplevel-reorder -fno-reorder-functions -fno-delete-null-pointer-checks '
         '-fno-shrink-wrap '
         '-ffunction-sections -fdata-sections -fno-jump-tables -fno-merge-constants -fno-common -fno-ident -w').split()
HEAD = re.compile(r'^(?!\s)(?P<head>.*?\b(?P<name>\w+)\((?P<params>.*)\)) \{ RA_ENTER\("(?P=name)"\);')

# The program's own memory is what the machine code read and wrote, access for access: a device's
# register, or a flag an interrupt sets, is read as often as it was.
CONSOLE = '''#ifndef RA_CONSOLE_H
#define RA_CONSOLE_H
#define inline __inline__ __attribute__((always_inline))
#include "../runtime/rhipper.h"
typedef ra_u128 __attribute__((aligned(16))) ra_al_u128;
typedef float ra_al_float;
#undef RA_U8
#undef RA_U16
#undef RA_U32
#undef RA_U64
#undef RA_F32
#define RA_U8(a) (*(volatile uint8_t *)(uintptr_t)(a))
#define RA_U16(a) (*(volatile uint16_t *)(uintptr_t)(a))
#define RA_U32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define RA_U64(a) (*(volatile uint64_t *)(uintptr_t)(a))
#define RA_F32(a) (*(volatile float *)(uintptr_t)(a))
// The compiler leaves a volatile read and its extension apart, which the processor does in one.
#define RA_LOAD(op, from, to, a) ({ to v; __asm__ volatile(op " %0,%1" : "=r"(v) : "m"(*(volatile from *)(uintptr_t)(a))); v; })
#define RA_LB(a) RA_LOAD("lb", int8_t, uint64_t, a)
#define RA_LH(a) RA_LOAD("lh", int16_t, uint64_t, a)
#define RA_LW(a) RA_LOAD("lw", int32_t, uint64_t, a)
#define RA_LBU64(a) RA_LOAD("lbu", uint8_t, uint64_t, a)
#define RA_LHU64(a) RA_LOAD("lhu", uint16_t, uint64_t, a)
#define RA_LBU32(a) RA_LOAD("lbu", uint8_t, uint32_t, a)
#define RA_LHU32(a) RA_LOAD("lhu", uint16_t, uint32_t, a)
#define RA_FIELD(x) __builtin_choose_expr(__builtin_types_compatible_p(__typeof__(x), uint32_t), RA_LW(&(x)), (uint64_t)(int32_t)(x))
// A quadword goes in one access, as a device's queue takes it.
#define RA_AT(a) ((void *)(uintptr_t)(a))
// The program's `$gp`, which the small data is reached from.
register uint8_t *ra_gp __asm__("$28");
// A register nothing set, with what it has.
#undef RA_ANY
#undef RA_ANYF
// Each is another one: of two alike the compiler makes one value, and moves it to both places.
#define RA_ANY(type) ({ type any; __asm__("# any %1" : "=r"(any) : "i"(__COUNTER__)); any; })
#define RA_ANYF(type) ({ type any; __asm__("# any %1" : "=f"(any) : "i"(__COUNTER__)); any; })
// The only trap the C has left is the machine code's own `break`.
#define ra_trap(at, code) __asm__ volatile("break")
// A whole register is written in none of those a function has to hand back as they were: this
// compiler would keep only half of one, and the program's own code may have a quadword there.
__attribute__((always_inline)) static inline ra_u128 ra_lq(void *at) {
    register uint64_t low __asm__("$2"), high __asm__("$3");
    __asm__ volatile("lq %0,0(%2)\\n\\tpcpyud %1, %0, $0" : "=&r"(low), "=r"(high) : "r"(at) : "memory");
    return (ra_u128)high << 64 | low;
}
__attribute__((always_inline)) static inline void ra_sq(void *at, ra_u128 value) {
    register uint64_t both __asm__("$2");
    __asm__ volatile("pcpyld %0, %1, %2\\n\\tsq %0,0(%3)"
                     : "=&r"(both) : "r"((uint64_t)(value >> 64)), "r"((uint64_t)value), "r"(at) : "memory");
}
// One instruction, by its word, on the system registers, the caches or the first vector unit; what
// it reads or writes of the general registers is moved to $2.
#define RA_WORD(w) __attribute__((always_inline)) static inline
RA_WORD() void ra_r5900_run(uint32_t w) { __asm__ volatile(".word %0\\n\\tsync.p" : : "i"(w) : "memory"); }
RA_WORD() void ra_r5900_in(uint32_t w, uint64_t v) {
    register uint64_t r __asm__("$2") = v;
    __asm__ volatile(".word %0\\n\\tsync.p" : : "i"((w & ~0x1f0000u) | 0x20000u), "r"(r) : "memory");
}
RA_WORD() void ra_r5900_in_quad(uint32_t w, uint64_t low, uint64_t high) {
    register uint64_t r __asm__("$2") = low;
    __asm__ volatile("pcpyld $2, %2, $2\\n\\t.word %1" : "+r"(r) : "i"((w & ~0x1f0000u) | 0x20000u), "r"(high) : "memory");
}
RA_WORD() uint64_t ra_r5900_out(uint32_t w) {
    register uint64_t r __asm__("$2");
    __asm__ volatile(".word %1" : "=r"(r) : "i"((w & ~0x1f0000u) | 0x20000u) : "memory");
    return r;
}
RA_WORD() uint64_t ra_r5900_out_high(uint32_t w) {
    register uint64_t r __asm__("$2");
    __asm__ volatile(".word %1\\n\\tpcpyud $2, $2, $0" : "=r"(r) : "i"((w & ~0x1f0000u) | 0x20000u) : "memory");
    return r;
}
RA_WORD() void ra_r5900_at(uint32_t w, uint32_t at) {
    register uint32_t r __asm__("$2") = at;
    __asm__ volatile(".word %0" : : "i"((w & ~0x3e0ffffu) | 0x400000u), "r"(r) : "memory");
}
__attribute__((always_inline)) static inline uint64_t ra_r5900_syscall(uint32_t w, uint64_t number, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t a4) {
    register uint64_t n __asm__("$3") = number, answer __asm__("$2");
    register uint64_t r0 __asm__("$4") = a0, r1 __asm__("$5") = a1, r2 __asm__("$6") = a2, r3 __asm__("$7") = a3, r4 __asm__("$8") = a4;
    __asm__ volatile("syscall" : "=r"(answer), "+r"(n), "+r"(r0), "+r"(r1), "+r"(r2), "+r"(r3), "+r"(r4) : : "$1", "$9",
                     "$10", "$11", "$12", "$13", "$14", "$15", "$24", "$25", "hi", "lo", "memory");
    return answer;
}
// The processor's own arithmetic on single floats, which the C names by their bits.
#define ra_f32_ftz_add ra_fpu_add
#define ra_f32_ftz_sub ra_fpu_sub
#define ra_f32_ftz_mul ra_fpu_mul
#define ra_f32_ftz_div ra_fpu_div
#define ra_f32_ftz_sqrt ra_fpu_sqrt
#define ra_f32_ftz_rsqrt ra_fpu_rsqrt
#define ra_f32_ftz_cvt_s_w ra_fpu_cvt_s_w
#define ra_f32_ftz_cvt_w_s ra_fpu_cvt_w_s
#define RA_FLOAT(name, op) __attribute__((always_inline)) static inline uint32_t ra_fpu_##name(uint32_t a, uint32_t b) { \\
    union { uint32_t w; float f; } x = { .w = a }, y = { .w = b }, z; \\
    __asm__(op " %0, %1, %2" : "=f"(z.f) : "f"(x.f), "f"(y.f)); \\
    return z.w; \\
}
RA_FLOAT(add, "add.s")
RA_FLOAT(sub, "sub.s")
RA_FLOAT(mul, "mul.s")
RA_FLOAT(div, "div.s")
RA_FLOAT(rsqrt, "rsqrt.s")
// The compiler branches on a compare itself, and must not know what is compared: to it a number of
// the largest exponent is none.
#define RA_COMPARE(name, op) __attribute__((always_inline)) static inline uint32_t ra_fpu_##name(uint32_t a, uint32_t b) { \\
    union { uint32_t w; float f; } x = { .w = a }, y = { .w = b }; \\
    __asm__("" : "+f"(x.f), "+f"(y.f)); \\
    return x.f op y.f; \\
}
#define ra_f32_ftz_eq ra_fpu_eq
#define ra_f32_ftz_lt ra_fpu_lt
#define ra_f32_ftz_le ra_fpu_le
RA_COMPARE(eq, ==)
RA_COMPARE(lt, <)
RA_COMPARE(le, <=)
#define RA_FLOAT1(name, op) __attribute__((always_inline)) static inline uint32_t ra_fpu_##name(uint32_t a) { \\
    union { uint32_t w; float f; } x = { .w = a }, z; \\
    __asm__(op " %0, %1" : "=f"(z.f) : "f"(x.f)); \\
    return z.w; \\
}
RA_FLOAT1(sqrt, "sqrt.s")
RA_FLOAT1(cvt_s_w, "cvt.s.w")
RA_FLOAT1(cvt_w_s, "cvt.w.s")
RA_BITCAST(u128_v16u8, ra_u128, ra_v16u8)
RA_BITCAST(v16u8_u128, ra_v16u8, ra_u128)
RA_BITCAST(u128_v8u16, ra_u128, ra_v8u16)
RA_BITCAST(v8u16_u128, ra_v8u16, ra_u128)
#endif
'''

# What the compiler calls for a product the processor has no instruction for.
HELP = '''#include "platform.h"
uint64_t __muldi3(uint64_t a, uint64_t b) {
    uint32_t al = (uint32_t)a, ah = (uint32_t)(a >> 32), bl = (uint32_t)b, bh = (uint32_t)(b >> 32);
    return (uint64_t)al * bl + ((uint64_t)(al * bh + ah * bl) << 32);
}
ra_u128 __multi3(ra_u128 a, ra_u128 b) {
    uint64_t x = (uint64_t)a, y = (uint64_t)b;
    uint32_t xl = (uint32_t)x, xh = (uint32_t)(x >> 32), yl = (uint32_t)y, yh = (uint32_t)(y >> 32);
    uint64_t ll = (uint64_t)xl * yl, lh = (uint64_t)xl * yh, hl = (uint64_t)xh * yl, hh = (uint64_t)xh * yh;
    uint64_t middle = (ll >> 32) + (uint32_t)lh + (uint32_t)hl;
    uint64_t high = hh + (lh >> 32) + (hl >> 32) + (middle >> 32);
    high += __muldi3(x, (uint64_t)(b >> 64)) + __muldi3((uint64_t)(a >> 64), y);
    return (ra_u128)high << 64 | (middle << 32 | (uint32_t)ll);
}
'''


def here(path):
    """A path as the compiler sees it."""
    path = os.path.abspath(path).replace('\\', '/')
    return f'/mnt/{path[0].lower()}{path[2:]}' if DISTRO and path[1] == ':' else path


def run(tool, *args, cwd):
    command = [PREFIX + tool, *args]
    if DISTRO:
        command = ['wsl', '-d', DISTRO, '--cd', here(cwd), '--', *command]
    return subprocess.run(command, capture_output=True, text=True, errors='replace', cwd=cwd,
                          env={**os.environ, 'MSYS_NO_PATHCONV': '1'})


class Elf:
    """The program's file: where its bytes are, and where memory is."""

    def __init__(self, data):
        self.data = bytearray(data)
        at, size, count = struct.unpack_from('<I', data, 28)[0], *struct.unpack_from('<HH', data, 42)
        self.segments = [p for p in (struct.unpack_from('<8I', data, at + n * size) for n in range(count)) if p[0] == 1]
        self.sections, self.sizes, self.gp = {}, {}, 0
        at, (size, count, names) = struct.unpack_from('<I', data, 32)[0], struct.unpack_from('<HHH', data, 46)
        if at and count:
            heads = [struct.unpack_from('<10I', data, at + n * size) for n in range(count)]
            text = heads[names][4]
            for h in heads:
                if h[3]:
                    name = data[text + h[0]:data.index(b'\0', text + h[0])].decode()
                    name = re.sub(r'\W', '_', name.lstrip('.'))
                    # Where several have one name, as those of a file without names, the first that holds anything.
                    if h[5] and name not in self.sections:
                        self.sections[name], self.sizes[name] = h[3], h[5]
                    if h[1] == 0x70000006:  # .reginfo, whose last word is $gp
                        self.gp, = struct.unpack_from('<I', data, h[4] + 20)
            # Memory past a segment's bytes that no section names is `.bss`, as `ras` has it.
            for _, _, start, _, size, memory, *_ in self.segments:
                if 'bss' not in self.sections and size and memory - size >= 0x1000:
                    self.sections['bss'], self.sizes['bss'] = start + size, memory - size
        else:
            # A program without a section table is one section without a name.
            _, _, self.sections[''], _, _, self.sizes[''], *_ = self.segments[0]

    def offset(self, at):
        for _, offset, start, _, size, *_ in self.segments:
            if start <= at < start + size:
                return offset + at - start
        return None

    def read(self, at, size):
        o = self.offset(at)
        return bytes(self.data[o:o + size])

    def write(self, at, data):
        o = self.offset(at)
        self.data[o:o + len(data)] = data

    def end(self):
        """Where the program ends in memory, what the linker calls `_end`."""
        return max(p[2] + p[5] for p in self.segments)

    def slot(self):
        """Where the headers have room for one more segment, or None."""
        at, (size, count) = struct.unpack_from('<I', self.data, 28)[0], struct.unpack_from('<HH', self.data, 42)
        for n in range(count):
            p = struct.unpack_from('<8I', self.data, at + n * size)
            if p[0] == 1 and not p[4] and not p[5]:
                return at + n * size
        after = at + count * size
        first = min((p[1] for p in self.segments if p[4]), default=0)
        return after if after + size <= first and not any(self.data[after:after + size]) else None

    def add(self, start, data):
        """One more segment, at `start`, with its bytes at the end of the file."""
        slot, (size, count) = self.slot(), struct.unpack_from('<HH', self.data, 42)
        self.data += bytes(-len(self.data) % 128)
        struct.pack_into('<8I', self.data, slot, 1, len(self.data), start, start, len(data), len(data), 7, 128)
        if slot == struct.unpack_from('<I', self.data, 28)[0] + count * size:
            struct.pack_into('<H', self.data, 44, count + 1)
        self.data += data


def names_of(elf, functions, value):
    """Where the program names the address `value`: the pairs of instructions that make it, each
    with its function and how far past `value` it is (a start of the heap rounds up, `_end + 3 & ~3`),
    and the words of data; None where a pair is not one that can be changed. The start-up code's
    first, before its first system call, is left out: it clears the memory up to there."""
    entry, = struct.unpack_from('<I', elf.data, 24)
    pairs, inside = [], set()
    for name, f in functions.items():
        start = int(f['addr'], 16)
        words = struct.unpack(f'<{f["size"] // 4}I', elf.read(start, f['size'] // 4 * 4))
        inside.update(range(start, start + len(words) * 4, 4))
        high, starting = {}, start <= entry < start + f['size']
        for n, w in enumerate(words):
            op, rs, rt, low = w >> 26, w >> 21 & 31, w >> 16 & 31, w & 0xffff
            starting = starting and w != 12
            if op == 15:
                high[rt] = [low, start + n * 4, 0]
                continue
            if rs in high and (op in (9, 13, 25) or op >= 32 or op in (26, 27, 30, 31)):
                its = high[rs]
                its[2] += 1
                past = (its[0] << 16) + (low if op == 13 else (low ^ 0x8000) - 0x8000) - value
                if 0 <= past < 16 and not starting:
                    if op not in (9, 25) or rs != rt or its[2] > 1:
                        return None
                    pairs.append((name, its[1], start + n * 4, past))
            high.pop((w >> 11 & 31) if op in (0, 28) else rt, None)
    data = []
    for _, offset, start, _, length, *_ in elf.segments:
        words = struct.unpack_from(f'<{length // 4}I', elf.data, offset)
        data += [start + n * 4 for n, w in enumerate(words) if w == value and start + n * 4 not in inside]
    return pairs, data


def called(elf, functions, address):
    """Who goes to a function by its address: for each function, the ones its machine code calls or
    may name, by any upper half and any lower one in it; and those anything else names, which is
    what lies between the functions, read as code too, a word of the data and the program's entry."""
    at = {a: name for name, a in address.items()}

    def named(start, size):
        words = struct.unpack(f'<{size // 4}I', elf.read(start, size // 4 * 4))
        high = {(w & 0xffff) << 16 for w in words if w >> 26 == 15}
        low = {w & 0xffff if w >> 26 == 13 else (w & 0xffff ^ 0x8000) - 0x8000 for w in words if w >> 26 in (9, 13, 25)}
        return {at[t] for t in (*targets(elf, start, size), *(h + n for h in high for n in low)) if t in at}

    by_code = {name: named(address[name], f['size']) for name, f in functions.items()}
    entry, = struct.unpack_from('<I', elf.data, 24)
    by_all = {at[entry]} if entry in at else set()
    spans = sorted((address[n], address[n] + f['size']) for n, f in functions.items())
    for _, offset, start, _, length, *_ in elf.segments:
        words = struct.unpack_from(f'<{length // 4}I', elf.data, offset)
        by_all |= {at[w] for w in words if w in at}
        past = start
        for a, b in spans:
            if start <= a < start + length:
                if a > past:
                    by_all |= named(past, a - past)
                past = max(past, b)
        code_end = min(past + 0x1000, start + length)
        if past > start and code_end > past:
            by_all |= named(past, code_end - past)
    return by_code, by_all


def sources(directory):
    """The functions of the emitted files: name -> its file, its lines and its parameters."""
    found, files = {}, {}
    for file in sorted(f for f in os.listdir(directory) if re.fullmatch(r'program(_\d+)?\.c', f)):
        with open(os.path.join(directory, file), encoding='utf-8') as f:
            lines = files[file] = f.read().split('\n')
        n = 0
        while n < len(lines):
            m = HEAD.match(lines[n])
            if m:
                end = next(k for k in range(n, len(lines)) if lines[k] == '}')
                found[m['name']] = file, n, end, m['params']
                n = end
            n += 1
    return found, files


def upper_halves(body, params):
    """A function's body without the reads of the upper halves of registers that nothing gave it:
    `state` + 5 + n is that of `$n`, and only an argument's can hold something. What is there is
    whatever was, which a program stores beside a value and never looks at. The halves of the
    registers a function hands back as they were are its own to work with in between, and nobody's
    way to pass a value: they are variables here. The lines stay as many."""
    text = '\n'.join(body)
    if not re.search(r'\bstate\b', text):
        return body
    at = {m[1]: int(m[2]) for m in re.finditer(r'\b(\w+) = state \+ (\d+);', text)}
    if any(len(re.findall(rf'\b{name} = ', text)) > 1 for name in at):
        return body
    now = re.sub(r'(?:\buint8_t \*)?\b\w+ = state \+ \d+;', ';', text)
    for name, n in at.items():
        now = re.sub(rf'^( *uint8_t \*){name};$', ';', now, flags=re.M)
        now = re.sub(rf'\b{name}\b', f'state + {n}', now)
    own = {n for n in map(int, re.findall(r'RA_U64\(state \+ (\d+)\)', now)) if n - 5 in (*range(16, 24), 30, 31)}
    now = re.sub(r'RA_U64\(state \+ (\d+)\)', lambda m: f'upper_{m[1]}' if int(m[1]) in own else m[0], now)
    now = ''.join(f'uint64_t upper_{n} = RA_ANY(uint64_t); ' for n in sorted(own)) + now
    # The floats have registers of their own.
    arguments = 0 if params == 'void' else sum(not p.lstrip().startswith('float ') for p in params.split(','))
    reads = [int(n) - 5 for n in re.findall(r'RA_U64\(state \+ (\d+)\)', now)]
    if re.search(r'RA_U64\(state \+ \d+\) = ', now) or any(4 <= n < 4 + arguments for n in reads):
        return body
    now = re.sub(r'RA_U64\(state \+ \d+\)', 'RA_ANY(uint64_t)', now)
    return body if re.search(r'\bstate\b', now) else now.split('\n')


def machine(platform, window):
    """The program's calls on the kernel and on the devices, as the console does them. The devices
    are in `window`: a program of the kernel's space reaches them past the memory map, which it
    has yet to set up when it first does."""
    out = []
    kept = ', '.join(f'"${n}"' for n in (1, *range(4, 16), 24, 25)), ', '.join(f'"$f{n}"' for n in range(20))
    for m in re.finditer(r'^(\w+) (ra_\w+)\(([^)]*)\);(?: // syscall (-?\d+))?$', platform, re.M):
        result, name, params, number = m.groups()
        if name.startswith(('ra_r5900_', 'ra_f32_ftz_')):
            continue
        count = 0 if params == 'void' else params.count(',') + 1
        body = f'__attribute__((always_inline)) static inline {result} {name}({params}) {{ '
        if number:
            body += f'register int64_t number __asm__("$3") = {number}; register uint64_t answer __asm__("$2"); '
            body += ''.join(f'register uint64_t r{n} __asm__("${n + 4}") = a{n}; ' for n in range(count))
            outputs = ', '.join(['"=r"(answer)', '"+r"(number)', *(f'"+r"(r{n})' for n in range(count))])
            taken = {f'"${n + 4}"' for n in range(count)}
            clobbers = ', '.join([*(r for r in kept[0].split(', ') if r not in taken), kept[1], '"hi"', '"lo"', '"memory"'])
            body += f'__asm__ volatile("syscall" : {outputs} : : {clobbers}); '
            body += '' if result == 'void' else 'return answer; '
        else:
            bits = re.search(r'\d+$', name)[0]
            place = f'*(volatile uint{bits}_t *)(uintptr_t)({window:#x}u | (uint32_t)a0)'
            body += f'{place} = a1; ' if '_write' in name else f'return {place}; '
        out.append(body + '}')
    return '\n'.join(out) + '\n'


class Texts:
    """Where the program has its strings: never inside a function, whose bytes say `%s` by chance
    and make room for others, and rather where an instruction or a word of the data points."""

    def __init__(self, elf, functions):
        self.elf, self.known = elf, {}
        self.code = sorted((int(f['addr'], 16), int(f['addr'], 16) + f['size']) for f in functions.values())
        self.named = set()
        for start, end in self.code:
            high = {}
            for w, in struct.iter_unpack('<I', elf.read(start, end - start & ~3)):
                op, rs, rt, low = w >> 26, w >> 21 & 31, w >> 16 & 31, w & 0xffff
                if op == 15:
                    high[rt] = low << 16
                elif rs in high and op in (9, 13, 25):
                    self.named.add(high[rs] + (low if op == 13 else (low ^ 0x8000) - 0x8000) & 0xffffffff)
        for _, offset, _, _, size, *_ in elf.segments:
            self.named.update(struct.unpack_from(f'<{size // 4}I', elf.data, offset))

    def find(self, text):
        """The address of `text`, its zero at the end included, or None."""
        if text not in self.known:
            places = []
            for _, offset, address, _, size, *_ in self.elf.segments:
                found = self.elf.data.find(text, offset, offset + size)
                while found >= 0:
                    at = address + found - offset
                    k = bisect.bisect(self.code, (at, 1 << 40)) - 1
                    if not (k >= 0 and at < self.code[k][1]) \
                            and not (k + 1 < len(self.code) and self.code[k + 1][0] < at + len(text)):
                        places.append((at not in self.named, at))
                    found = self.elf.data.find(text, found + 1, offset + size)
            self.known[text] = min(places)[1] if places else None
        return self.known[text]


def strings(line, texts):
    """A line's string literals as the addresses the program has the same text at."""
    if '"' not in line or line.lstrip().startswith(('#', '//')):
        return line

    def at(m):
        try:
            text = m[1].encode('latin-1').decode('unicode_escape').encode('latin-1') + b'\0'
        except UnicodeError:
            return m[0]
        found = texts.find(text)
        return m[0] if found is None else f'((uint8_t *){found:#x}u)'
    return re.sub(r'(?<![\w"])"((?:[^"\\]|\\.)*)"(?!\s*")', at, line)


def of_code(lines, change):
    """`change` over the lines that are not the program's data, where a literal is an array's bytes."""
    data = False
    for line in lines:
        data = data or re.match(r'\w[^"(]*(?:\([^"]*\))? = ', line) is not None
        yield line if data else change(line)
        data = data and not line.rstrip().endswith(';')


def waits(text):
    """A loop that does nothing but count is a wait, which the compiler would take out."""
    return re.sub(r'^( *do \{\n)((?: *\w+ = [\w +-]+;\n)+)(?= *\} while )', r'\1__asm__ volatile("");\n\2', text, flags=re.M)


class Unknown(Exception):
    """A frame that is not laid out as the ones this knows."""


def frames(assembly):
    """The compiler's assembly with every frame a multiple of 16 bytes, which the program's own
    functions count on when they keep a quadword on the stack and this compiler does not know of,
    and the functions whose frame is not known: name -> why."""
    out, at, refused = [], 0, {}
    for m in re.finditer(r'^\t\.ent\t(\w+)$.*?^\t\.end\t\1$', assembly, re.M | re.S):
        try:
            body = frame(m[0])
        except Unknown as why:
            body, refused[m[1]] = m[0], str(why)
        out += [assembly[at:m.start()], body]
        at = m.end()
    return ''.join(out) + assembly[at:], refused


def frame(body):
    """One function's part of it. The program's own frame in the C (`own_frame`) is moved to a
    multiple of 16 as well, which spares the code that would round its address up."""
    m = re.search(r'^\s*\.frame\s+(\$\w+),(\d+),.*\bargs= (\d+)', body, re.M)
    register, size, args = m[1], int(m[2]), int(m[3])
    places = re.findall(r'^\s*# frame (.*)$', body, re.M)
    own = [re.fullmatch(r'(?:(\d+)|%lo\(\w+\))?\(\$sp\)', p) for p in places]
    if register != '$sp' or any(o is None for o in own):
        raise Unknown(f'a frame that is not at the stack pointer: {register} {places}')
    # What the function hands its callees stays at the stack pointer; the rest goes up by `shift`,
    # and what its caller left it, above the frame, by `pad` more.
    shift = 8 if own and int(own[0][1] or 0) % 16 else 0
    pad = -(size + shift) % 16
    if not shift and not pad:
        return body
    moved = lambda n: n + (shift if n >= args else 0) + (pad if n >= size else 0)
    out = []
    for line in body.split('\n'):
        # Below the stack pointer's own alignment, which the compiler knows, the two are one.
        line = re.sub(r'^(\s*)ori(\s+\$\w+,\$sp,)(0x[0-9a-f]+)$', lambda m: f'{m[1]}addiu{m[2]}{int(m[3], 16)}', line)
        if m := re.match(r'(\s*d?addiu\s+\$sp,\$sp,)(-?\d+)$', line):
            if abs(int(m[2])) != size:
                raise Unknown(f'a stack pointer that moves by part of its frame: {line.strip()}')
            line = m[1] + str(int(m[2]) + (shift + pad) * (1 if int(m[2]) > 0 else -1))
        elif re.match(r'\s*(?!s[wd]\s)\w+\s+\$sp,', line) or (shift and re.match(r'\s*s[wd]\s+\$sp,', line)):
            raise Unknown(f'a stack pointer that is used another way: {line.strip()}')
        elif m := re.match(r'(\s*)move\s+(\$\w+),\$sp$', line):
            if moved(0):
                line = f'{m[1]}addiu\t{m[2]},$sp,{moved(0)}'
        elif not moved(0) and re.match(r'\s*(d?addu\s+\$\w+,(\$\w+,\$sp|\$sp,\$\w+)|mov[nz]\s+\$\w+,\$sp,\$\w+)$', line):
            pass  # An index into what is at the stack pointer, or its address, which stays there.
        elif '$sp' in line and not line.lstrip().startswith(('.', '#')):
            now = re.sub(r'^(\s*\w+\s+\$\w+,)(\d+)(\(\$sp\))', lambda m: m[1] + str(moved(int(m[2]))) + m[3], line)
            now = re.sub(r'^(\s*d?addiu\s+\$\w+,\$sp,)(\d+)$', lambda m: m[1] + str(moved(int(m[2]))), now)
            if now == line and not re.match(r'\s*(\w+\s+\$\w+,(\d+\(\$sp\)|\$sp,\d+)|s[wd]\s+\$sp,.*)$', line):
                raise Unknown(f'a use of the stack that is not known: {line.strip()}')
            line = now
        out.append(line)
    return '\n'.join(out)


def own_frame(text):
    """The program's own frame in the C, named to `frame` where the compiler puts it."""
    return re.sub(r'^    uint8_t frame_mem\[(\d+)\] RA_ALIGNED\(16\);\n    uint8_t \*frame = \(uint8_t \*\)&frame_mem;$',
                  r'    _Alignas(8) uint8_t frame_mem[\1]; __asm__ volatile("# frame %0" : : "m"(frame_mem));\n'
                  r'    uint8_t *const frame = frame_mem;', text, flags=re.M)


def quadwords(line):
    """A line's accesses of a quadword of the program's memory, by the instructions for one."""
    line = re.sub(r'^(\s*)\*\(ra_ua_u128 \*\)\((.*)\) = (.*);$', r'\1ra_sq(RA_AT(\2), \3);', line)
    at = 0
    while (at := line.find('*(ra_ua_u128 *)(', at)) >= 0:
        start = at + len('*(ra_ua_u128 *)')
        depth, end = 0, start
        while True:
            depth += {'(': 1, ')': -1}.get(line[end], 0)
            end += 1
            if not depth:
                break
        line = f'{line[:at]}ra_lq(RA_AT{line[start:end]}){line[end:]}'
    return line


def extended(line):
    """A line's reads of a part of a register, extended to the whole, by the instruction that does both."""
    line = re.sub(r'\(int(8|16)_t\)RA_U\1\(', lambda m: f'RA_L{"B" if m[1] == "8" else "H"}(', line)
    line = re.sub(r'\(uint(32|64)_t\)RA_U(8|16)\(', lambda m: f'RA_L{"B" if m[2] == "8" else "H"}U{m[1]}(', line)
    line = line.replace('(uint64_t)(int32_t)RA_U32(', 'RA_LW(')
    return re.sub(r'\(uint64_t\)\(int32_t\)([a-z]\w*(?:->|\.)f\d+)\b(?![\[.(]|->)', r'RA_FIELD(\1)', line)


def volatile(text):
    """The structures of the program's memory with volatile members, so that they are read as they were."""
    out, inside = [], False
    for line in text.split('\n'):
        if re.match(r'^(RA_PACKED_BEGIN )?(struct|union) \w+ \{', line):
            inside = 'State' not in line
        elif line.startswith('}'):
            inside = False
            line = line.replace('RA_PACKED_END', '__attribute__((packed, aligned(16)))')
        elif inside and re.match(r'^\s+(u?int\d+_t|float|struct|union|void|ra_\w+)\b', line):
            line = re.sub(r'^(\s+)', r'\1volatile ', line)
        out.append(line)
    return '\n'.join(out)


def sections(directory, name):
    """The sections of an object: name -> size, and what each refers to."""
    sizes, refs, of = {}, collections.defaultdict(set), None
    for line in run('objdump', '-h', name, cwd=directory).stdout.split('\n'):
        m = re.match(r'\s*\d+ (\S+)\s+([0-9a-f]{8}) ', line)
        if m:
            sizes[m[1]] = int(m[2], 16)
    # A constant's own label (`.LC3`) is its section's.
    label = {}
    for line in run('objdump', '-t', '--special-syms', name, cwd=directory).stdout.split('\n'):
        m = re.match(r'[0-9a-f]+ .{7} (\S+)\t[0-9a-f]+ (\.L\S+)$', line)
        if m:
            label[m[2]] = m[1]
    for line in run('objdump', '-r', name, cwd=directory).stdout.split('\n'):
        m = re.match(r'RELOCATION RECORDS FOR \[(\S+)\]', line)
        if m:
            of = m[1]
        elif of and (m := re.match(r'[0-9a-f]+ R_\w+\s+(\S+?)([-+]0x[0-9a-f]+)?$', line)):
            refs[of].add(label.get(m[1], m[1]))
    return sizes, refs


def targets(elf, at, size):
    """Where the branches and jumps of machine code go."""
    code = elf.read(at, size)
    for n in range(0, len(code) - 3, 4):
        w, = struct.unpack_from('<I', code, n)
        op = w >> 26
        if op in (2, 3):
            yield (at + n) & 0xf0000000 | (w & 0x3ffffff) << 2
        elif op in (4, 5, 6, 7, 20, 21, 22, 23) or op == 1 and (w >> 16 & 31) in (0, 1, 2, 3, 16, 17, 18, 19) \
                or op in (16, 17, 18) and (w >> 21 & 31) == 8:
            yield at + n + 4 + ((w & 0xffff ^ 0x8000) - 0x8000) * 4


def by_register(elf, at, size):
    """Whether machine code jumps by a register that is not `$ra`."""
    return any(w & 0xfc1fffff == 8 and w >> 21 != 31 for w, in struct.iter_unpack('<I', elf.read(at, size & ~3)))


def begins(elf, at, to):
    """Whether code can begin at `to`, in the middle of a function at `at`, for an address that lies
    alone in the data: past a jump that is always taken, its slot and the padding. Any other such
    word is a number that looks like an address: a pair of coordinates, a float, a few letters."""
    words = struct.unpack(f'<{(to - at) // 4}I', elf.read(at, to - at))
    n = len(words) - 1
    while n >= 0 and not words[n]:
        n -= 1
    # `j`, `jr` and `b` (`beq $0, $0`); the last word that is no `nop` is one, or its slot.
    return any(w >> 26 == 2 or w & 0xfc1fffff == 8 or w >> 16 == 0x1000 for w in words[max(n - 1, 0):n + 1])


def stored(elf, at, size):
    """Where machine code stores registers in its frame: the frame's size, and offset -> registers."""
    frame, stores = 0, collections.defaultdict(set)
    for w, in struct.iter_unpack('<I', elf.read(at, size & ~3)):
        op, base, register, offset = w >> 26, w >> 21 & 31, w >> 16 & 31, (w & 0xffff ^ 0x8000) - 0x8000
        if w >> 16 == 0x27bd and offset < 0 and not frame:  # addiu $sp, $sp, -frame
            frame = -offset
        elif op in (43, 57, 63) and base == 29:  # sw, swc1, sd
            stores[offset].add(register if op != 57 else -1)
        elif op == 31 and base == 29 and register in KEPT:  # sq
            stores[offset].add(register)
    return frame, stores


KEPT = {*range(16, 24), 30, 31}


def passes(stores):
    """Whether a function with these stores puts an argument on the stack: at its start, and not to
    save a kept register there. One that is saved in another place is an argument here."""
    return any(r not in KEPT or any(r in its for at, its in stores.items() if at) for r in stores.get(0, ()))


def effects(w):
    """The registers an instruction reads and writes, as bits: the general ones, then the float ones."""
    op, rs, rt, rd, sa, funct = w >> 26, w >> 21 & 31, w >> 16 & 31, w >> 11 & 31, w >> 6 & 31, w & 63
    s, t, d = 1 << rs, 1 << rt, 1 << rd
    fs, ft, fd = d << 32, t << 32, 1 << sa + 32
    if op == 0:
        if funct in (0, 2, 3, 56, 58, 59, 60, 62, 63):
            return t, d
        if funct in (8, 17, 19, 41):
            return s, 0
        if funct in (12, 13, 15):
            return 0, 0
        return s | t | (d if funct in (10, 11) else 0), 0 if funct in (26, 27) or funct >= 48 and funct < 56 else d
    if op in (1, 6, 7, 22, 23, 47, 51, 54, 62):
        return s, 0
    if op in (4, 5, 20, 21, 31, *range(40, 47), 63):
        return s | t, 0
    if op in (*range(8, 15), *range(24, 28), 30, *range(32, 40), 55):
        return s, t  # Of an unaligned load each half leaves the other's: together they read nothing.
    if op == 15:
        return 0, t
    if op == 28:
        return s | t, d
    if op == 49:
        return s, ft
    if op == 57:
        return s | ft, 0
    if op in (16, 17, 18) and rs < 8:
        if rs > 3:
            return t, fs if op == 17 and rs == 4 else 0
        return fs if op == 17 and rs == 0 else 0, t
    if op == 17 and rs == 16:
        return fs | (0 if funct in (5, 6, 7, 36) else ft), 0 if funct >= 48 or funct in (24, 25, 26, 30, 31) else fd
    if op == 17 and rs == 20:
        return fs, fd
    return 0, 0


# What a call may change by the convention, but for where results are: `$v1` and up, `$f1` and up.
SCRATCH = sum(1 << r for r in (1, 3, *range(4, 16), 24, 25, *range(33, 52)))


RESULTS = 1 << 2 | 1 << 32


def changed_by(elf, functions):
    """What a call of the function at an address changes, with all that one calls: address -> bits.
    What is reached through a register, or is no function here, may change every one."""
    size = {int(f['addr'], 16): f['size'] for f in functions.values()}
    known = {}

    def changes(at):
        reached, work, bits = {at}, [at], RESULTS
        while work:
            to = work.pop()
            if to not in known:
                if to not in size:
                    return SCRATCH | RESULTS
                own, goes = 0, set()
                for w, in struct.iter_unpack('<I', elf.read(to, size[to] & ~3)):
                    own |= effects(w)[1]
                    if w >> 26 == 0 and (w & 63 == 9 or w & 63 == 8 and w >> 21 != 31):
                        own |= SCRATCH
                goes = {t for t in targets(elf, to, size[to]) if not to <= t < to + size[to]}
                known[to] = own, goes
            own, goes = known[to]
            bits |= own
            work += goes - reached
            reached |= goes
        return bits

    memo = {}
    return lambda at: memo[at] if at in memo else memo.setdefault(at, changes(at))


def whole(w):
    """The register an instruction writes all 128 bits of, if it does: `lq`, `qmfc2`, a parallel one."""
    if w >> 26 == 30 or w >> 21 == 0x241:
        return w >> 16 & 31
    if w >> 26 == 28 and w & 63 in (8, 9, 40, 41):
        return w >> 11 & 31
    return None


def givers(elf, functions):
    """Who hands a function a quadword in a register, as a function of its address and the register:
    those that call it and make one there, and those between, that leave there what they were given."""
    callers, makes, writes = collections.defaultdict(set), {}, {}
    for f in functions.values():
        at = int(f['addr'], 16)
        for to in targets(elf, at, f['size']):
            callers[to].add(at)
        words = [w for w, in struct.iter_unpack('<I', elf.read(at, f['size'] & ~3))]
        makes[at] = {whole(w) for w in words}
        writes[at] = 0
        for w in words:
            writes[at] |= effects(w)[1]
    named = {int(f['addr'], 16): name for name, f in functions.items()}

    def give(at, register):
        # From the function up through those that write nothing there, then down again from each
        # that makes a quadword to those it reaches the function by.
        above, work = {at: set()}, [at]
        while work:
            to = work.pop()
            for its in callers[to]:
                if its in above:
                    above[its].add(to)
                    continue
                above[its] = {to}
                if register not in makes[its] and not writes[its] >> register & 1:
                    work.append(its)
        out, work = set(), [its for its in above if its != at and register in makes[its]]
        while work:
            its = work.pop()
            if its != at and its not in out:
                out.add(its)
                work += above[its]
        return {named[its] for its in out}

    return give


# What a caller by the convention hands nothing in: `$at` to `$v1`, `$t4` to `$t7`, `$t8` and `$t9`,
# and the float registers before the arguments'.
NO_ARGUMENT = sum(1 << r for r in (1, 2, 3, *range(12, 16), 24, 25, *range(32, 44)))


def asks(elf, at, size, changes):
    """The registers a function reads what its caller left in, though they carry no arguments: the
    helper that calls through a pointer to a member takes it in `$t9`."""
    return liveness(elf, at, size, changes)[0][0] & NO_ARGUMENT


def keeps_gp(elf, at, size):
    """Whether a function of a program whose header has no `$gp`, as the kernel's, moves or stores its
    caller's: who registers a handler has it called with it. C has no name for that."""
    def takes(w):
        op, rs, rt = w >> 26, w >> 21 & 31, w >> 16 & 31
        return op == 0 and 28 in (rs, rt) or op in (31, 40, 41, 43, 63) and rt == 28
    return not elf.gp and any(takes(w) for w, in struct.iter_unpack('<I', elf.read(at, size & ~3)))


def relies(elf, at, size, changes):
    """The functions machine code calls with a value of its own in a register the convention gives to
    the callee, and reads after, since its compiler knew that the callee `changes` it not."""
    live, called = liveness(elf, at, size, changes)
    return {to for ways, to, call in called.values() if call and to is not None and SCRATCH & live[ways[0]] & ~changes(to)}


def liveness(elf, at, size, changes):
    """The registers whose values are still read from each instruction on; and the jumps, by their
    delay slots: where each goes on in the function, whom it calls, and whether it is a call."""
    words = struct.unpack(f'<{size // 4}I', elf.read(at, size & ~3))
    does = [effects(w) for w in words]
    after, called = [()] * len(words), {}
    for n, w in enumerate(words):
        op, link = w >> 26, w >> 26 == 0 and w & 63 == 9
        to = next(targets(Words(words[n]), at + n * 4, 4), None)
        if after[n] == 'slot':
            continue
        if op == 3 or link or to is not None or op == 0 and w & 63 == 8:
            inside = [(to - at) // 4] if to is not None and op != 3 and at <= to < at + len(words) * 4 else []
            always = op in (2,) or op == 0 and w & 63 == 8 or op in (4, 20) and not w >> 16 & 0x3ff
            ways = inside + ([] if always else [n + 2])
            after[n] = (n + 1,) + ((n + 2,) if op in (20, 21, 22, 23) or op == 17 and w >> 17 & 1 else ())
            if n + 1 < len(words):
                after[n + 1] = 'slot'
                called[n + 1] = ways, to if op == 3 else None, op == 3 or link
        else:
            after[n] = (n + 1,)
    for n, (ways, _, _) in called.items():
        after[n] = tuple(ways)
    live = [0] * (len(words) + 2)
    changed = True
    while changed:
        changed = False
        for n in range(len(words) - 1, -1, -1):
            out = 0
            for k in after[n]:
                out |= live[k]
            if n in called and called[n][2]:
                out &= ~(SCRATCH | RESULTS if called[n][1] is None else changes(called[n][1]))
            reads, writes = does[n]
            now = reads | out & ~writes
            if now != live[n]:
                live[n], changed = now, True
    return live, called


class Words:
    """One word of code, for who reads it from a program."""

    def __init__(self, word):
        self.word = word

    def read(self, _, size):
        return struct.pack('<I', self.word)[:size]


def breaks(body):
    """Whether what the lift has no more of a function for is where the machine code stops too: its
    own `break` (1, and 2 past one), the sum that overflows of an `add` (9), and past the end of a
    table of jumps (7), where it goes anywhere."""
    traps = re.findall(r'\bra_(unsupported|trap)\(\w+, (\w+)\)', '\n'.join(body))
    return bool(traps) and all(kind == 'trap' and code in ('1ull', '2ull', '7ull', '9ull') for kind, code in traps)


def build(directory, path, out, only=None):
    with open(path, 'rb') as f:
        elf = Elf(f.read())
    if only:
        with open(only, encoding='utf-8') as f:
            only = set(f.read().split())
    with open(os.path.join(directory, 'functions.json'), encoding='utf-8') as f:
        functions = {f['name']: f for f in json.load(f)}
    found, files = sources(directory)
    work = os.path.join(directory, 'console')
    os.makedirs(work, exist_ok=True)
    kept = {}
    for name, f in functions.items():
        if name not in found:
            kept[name] = 'it was not written'
        elif f['status'] != 'lifted' and not breaks(files[found[name][0]][found[name][1] + 1:found[name][2]]):
            kept[name] = 'the lift does not cover it'
        elif only is not None and name not in only:
            kept[name] = 'it was not asked for'
        elif re.search(r'\bargblock\b(?! RA_UNUSED)', found[name][3]):
            # Nobody passes it one: it reads its caller's stack, or jumps through a register with
            # its own stack as it came, which may be into a body of its own that is gone.
            kept[name] = 'it goes on with the stack it was given'
        elif any(w >> 26 in (9, 25) and w >> 16 & 31 == 28 or w >> 26 == 0 and w >> 11 & 31 == 28 and w & 63 > 7
                 for w, in struct.iter_unpack('<I', elf.read(int(f['addr'], 16), f['size'] & ~3))):
            kept[name] = 'it sets $gp'
        elif keeps_gp(elf, int(f['addr'], 16), f['size']):
            kept[name] = "it keeps its caller's $gp"
    # A function with a list of arguments as long as its caller likes puts the registers' at the top
    # of its frame, right below those on the stack, and walks from the one to the other. The C has
    # no more than the registers', so it stays, and so does who puts arguments of its on the stack.
    stack = {name: stored(elf, int(f['addr'], 16), f['size']) for name, f in functions.items()}
    lists = {int(functions[name]['addr'], 16) for name, (size, stores) in stack.items()
             if size and 11 in stores[size - 8] and 10 in stores[size - 16]}
    for name, f in functions.items():
        at = int(f['addr'], 16)
        if at in lists:
            kept.setdefault(name, 'it takes any number of arguments')
        elif passes(stack[name][1]) and lists & set(targets(elf, at, f['size'])):
            kept.setdefault(name, 'it passes arguments on the stack to one that takes any number')
    # Nor has C a way to hand a value on in a register that carries no arguments: who reads one there
    # stays, and so does who calls it.
    changes = changed_by(elf, functions)
    asking = {int(f['addr'], 16): name for name, f in functions.items()
              if f['size'] >= 8 and asks(elf, int(f['addr'], 16), f['size'], changes)}
    for name, f in functions.items():
        at = int(f['addr'], 16)
        if at in asking:
            kept.setdefault(name, 'it takes a value in a register that carries no arguments')
        elif not asking.keys().isdisjoint(targets(elf, at, f['size'])):
            kept.setdefault(name, 'it may pass a value in a register that carries no arguments')
    # A function that still names the machine's state takes or leaves something in the upper half of a
    # register, which C has no way to say: it stays, and so does who calls it and whom it calls.
    calls, quad, switches, give = {}, set(), set(), givers(elf, functions)
    for name, (file, start, end, params) in found.items():
        lines = files[file]
        lines[start + 1:end] = upper_halves(lines[start + 1:end], params)
        body = '\n'.join(lines[start + 1:end])
        calls[name] = {c for c in re.findall(r'\b([A-Za-z_]\w*)\(', body) if c in found}
        if re.search(r'\bstate\b', body):
            quad.add(name)
        if re.search(r'\bswitch \(', body):
            switches.add(name)
    for name in quad:
        kept.setdefault(name, 'it takes or leaves a quadword in a register')
        file, start, end, _ = found[name]
        if not re.search(r'\bstate\b.* = ', '\n'.join(re.sub(r'^\s*[\w ]+\*?\w+ = ', '', line) for line in files[file][start + 1:end])):
            # It only looks at what is there: a quadword in an argument's register, where one gave it any.
            looks = {int(n) - 5 for line in files[file][start + 1:end] for n in re.findall(r'\bstate \+ (\d+)', line)}
            for n in looks & {*range(4, 12)}:
                for other in give(int(functions[name]['addr'], 16), n):
                    kept.setdefault(other, 'it passes a quadword in a register')
            continue
        for other in calls[name] | {n for n, c in calls.items() if name in c}:
            kept.setdefault(other, 'it may pass a quadword in a register')

    files['help.c'] = HELP.split('\n')
    platform = ''
    if os.path.exists(os.path.join(directory, 'platform.h')):
        with open(os.path.join(directory, 'platform.h'), encoding='utf-8') as f:
            platform = f.read()
    with open(os.path.join(work, 'platform.h'), 'w', encoding='utf-8', newline='\n') as f:
        # A function's address, where it is a value, is what the machine code has too, wherever the C
        # goes: the program may look for one that it put into a table before.
        taken = sorted({n for lines in files.values() for n in re.findall(r'&(F_\w+)', '\n'.join(lines))})
        f.write('#pragma once\n#include "console.h"\n' + ''.join(f'extern uint8_t ra_at_{n}[];\n' for n in taken) + machine(platform, 0xa0000000 if elf.segments[0][2] >> 29 == 4 else 0))
    if os.path.exists(os.path.join(directory, 'program.h')):
        with open(os.path.join(directory, 'program.h'), encoding='utf-8') as f:
            text = f.read()
        text = re.sub(r'^\w[\w ]*\bra_(?:ee|[a-z0-9]+_(?:read|write)\d+)\w*\(.*\);\n', '', text, flags=re.M)
        with open(os.path.join(work, 'program.h'), 'w', encoding='utf-8', newline='\n') as f:
            text = text.replace('static inline ', '__attribute__((always_inline)) static inline ')
            f.write(volatile(text).replace('"rhipper.h"', '"platform.h"').replace('"runtime/rhipper.h"', '"platform.h"'))
    with open(os.path.join(work, 'console.h'), 'w', encoding='utf-8', newline='\n') as f:
        f.write(CONSOLE)

    def small(m):
        """A section of small data, all of it within reach of `$gp`, by its distance from it."""
        start, size = elf.sections.get(m[2][4:]), elf.sizes.get(m[2][4:])
        if not elf.gp or start is None or not elf.gp - 0x8000 <= start <= start + size <= elf.gp + 0x7ff0:
            return m[0]
        return f'#define {m[2]} (*(struct {m[1]} *)(ra_gp + ({start - elf.gp})))'

    texts = Texts(elf, functions)

    def write(file):
        lines = list(files[file])
        for name, (its, start, end, _) in found.items():
            if its == file and name in kept:
                lines[start] = f'{HEAD.match(lines[start])["head"]}; // {kept[name]}'
                lines[start + 1:end + 1] = [''] * (end - start)
        text = own_frame(waits(volatile('\n'.join(of_code(lines, lambda line: extended(quadwords(strings(line, texts))))))))
        # Its own declarations of what the header above defines go.
        text = re.sub(r'^\w[\w ]*\bra_(?:ee|[a-z0-9]+_(?:read|write)\d+)\w*\(.*\);$', '', text, flags=re.M)
        text = re.sub(r'^extern struct (\w+_t) (sec_\w+);$', small, text, flags=re.M)
        text = re.sub(r'&(?=F_\w)', '&ra_at_', text)
        with open(os.path.join(work, file), 'w', encoding='utf-8', newline='\n') as f:
            f.write(text.replace('"rhipper.h"', '"platform.h"').replace('"runtime/rhipper.h"', '"platform.h"'))

    def compile_all(which):
        for file in which:
            write(file)
        errors = dict(gcc(which, ['-I.', '-I..', '-S'], '', '.s'))
        for file in which:
            if ': error: ' not in errors[file] and os.path.exists(os.path.join(work, file + '.s')):
                with open(os.path.join(work, file + '.s'), encoding='utf-8') as f:
                    text, refused = frames(f.read())
                errors[file] += ''.join(f'\n{file}:{found[name][1] + 1}:1: error: {why}' for name, why in refused.items())
                with open(os.path.join(work, file + '.s'), 'w', encoding='utf-8', newline='\n') as f:
                    f.write(text)
        good = [file for file in which if ': error: ' not in errors[file]]
        for file, more in gcc(good, ['-c'], '.s', '.o'):
            errors[file] += more
        return [(file, errors[file]) for file in which]

    def gcc(which, how, source, result):
        jobs = []
        for file in which:
            command = [PREFIX + 'gcc', '-Os', *FLAGS, *how, file + source, '-o', file + result]
            if DISTRO:
                command = ['wsl', '-d', DISTRO, '--cd', here(work), '--', *command]
            jobs.append((file, subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, cwd=work,
                                                env={**os.environ, 'MSYS_NO_PATHCONV': '1'})))
            if len(jobs) % 8 == 0:
                jobs[-8][1].wait()
        return [(file, job.communicate()[1].decode('utf-8', 'replace')) for file, job in jobs]

    todo = sorted(files)
    for _ in range(12):
        again = []
        for file, errors in compile_all(todo):
            places = sorted((start, name) for name, (its, start, _, _) in found.items() if its == file)
            wrong = False
            for m in re.finditer(r'^(\S+?):(\d+):\d+: error: (.*)$', errors, re.M):
                n = bisect.bisect(places, (int(m[2]) - 1, '\x7f')) - 1
                if m[1] != file or n < 0:
                    raise SystemExit(f'{file}: {m[0][:300]}')
                if places[n][1] not in kept:
                    kept[places[n][1]] = f'it does not compile: {m[3][:100]}'
                    wrong = True
            if wrong:
                again.append(file)
            elif 'error' in errors:
                raise SystemExit(f'{file}: {errors[:600]}')
        todo = again
        if not todo:
            break
    else:
        raise SystemExit('the sources never compile')

    # What each function needs of its own object, and of the others.
    size, refs, where = {}, {}, {}
    for file in files:
        sizes, its = sections(work, file + '.o')
        for section, n in sizes.items():
            key = section if section.startswith('.text.') else f'{file}{section}'
            if n and section.split('.')[1] in ('text', 'rodata', 'data', 'sdata', 'bss', 'sbss'):
                size[key], refs[key], where[key] = n, set(), (file, section)
                for symbol in its.get(section, ()):
                    refs[key].add(f'{file}{symbol}' if symbol.startswith('.') and not symbol.startswith('.text.') else symbol)
    made = {k[6:] for k in size if k.startswith('.text.')}
    address = {name: int(f['addr'], 16) for name, f in functions.items()}
    base = {f'ra_at_{name}': at for name, at in address.items()}
    for name in set(re.findall(r'\bsec_\w+', ' '.join(s for r in refs.values() for s in r))):
        # A large one's bytes and its structure are a union, `sec_<name>_storage`.
        section = name[4:] if name[4:] in elf.sections else name[4:].removesuffix('_storage')
        if section in elf.sections:
            base[name] = elf.sections[section]
    base_of = lambda s: s in base or s in address

    def closure(name, seen):
        """The sections a function brings with it, or None if one needs what the console has not."""
        key = f'.text.{name}'
        if key in seen:
            return seen
        seen.add(key)
        for s in refs[key]:
            s = s[6:] if s.startswith('.text.') else s
            if s in size:
                if '.bss' in s or '.data' in s or '.sdata' in s or '.sbss' in s:
                    raise KeyError(f'it has data of its own ({s})')
                seen.add(s)
                if refs[s]:
                    raise KeyError(f'it has a table of addresses ({s})')
            elif s in address or s in base:
                pass
            elif s in made:
                closure(s, seen)
            else:
                raise KeyError(f'it needs {s}')
        return seen

    needs = {}
    for name in sorted(made & set(address)):
        try:
            needs[name] = closure(name, set())
        except KeyError as why:
            kept[name] = why.args[0]

    # The room a function leaves: its own bytes up to the next function, unless something that
    # stays, or a word of the program's data, goes into the middle of them.
    starts = sorted(address.values())
    room = {}
    for name in needs:
        at = address[name]
        after = bisect.bisect(starts, at)
        end = at + functions[name]['size']
        room[name] = min(end, starts[after]) - at if after < len(starts) else end - at
    into = set()
    for name, f in functions.items():
        inner = set(targets(elf, address[name], f['size']))
        into |= {t for t in inner if not address[name] <= t < address[name] + f['size']} if name in needs else inner
    code = [(address[n], address[n] + functions[n]['size']) for n in functions]
    first, last = min(a for a, _ in code), max(b for _, b in code)
    covered = sorted(code)
    named_at = {at: name for name, at in address.items()}

    def jumps(at):
        """Whether the function at `at` jumps by a register that is not `$ra`, and its C has a `switch`:
        where the lift found no table, the C still goes through it into the machine code."""
        return named_at[at] in switches and by_register(elf, at, functions[named_at[at]]['size'])

    def lone(at, table):
        """The words of `table`, too few for a table of jumps, that may lead into the function at `at`:
        all of them where it jumps by a register and the lift found no table."""
        name = named_at.get(at)
        if name is None or name not in switches and by_register(elf, at, functions[name]['size']):
            return table
        return [w for w in table if begins(elf, at, w)]

    for _, offset, start, _, length, *_ in elf.segments:
        words = struct.unpack_from(f'<{length // 4}I', elf.data, offset)
        # Three or more words in a row into one function that jumps by a register are its own table
        # of jumps, which its C has as a `switch`: nothing reads it once the function is C.
        table, whose = [], None
        for n, w in enumerate((*words, 0)):
            at, its = start + n * 4, None
            if first <= w < last and not w % 4:
                k = bisect.bisect(covered, (at, 1 << 40)) - 1
                if not (k >= 0 and covered[k][0] <= at < covered[k][1]):
                    k = bisect.bisect(covered, (w, 1 << 40)) - 1
                    its = covered[k] if covered[k][0] <= w < covered[k][1] else (w, w)
            if its != whose:
                if whose and not (len(table) >= 3 and named_at.get(whose[0]) in needs and jumps(whose[0])):
                    into.update(table if len(table) >= 3 else lone(whose[0], table))
                table, whose = [], its
            if its:
                table.append(w)
    into = sorted(into)
    for name in list(needs):
        at = address[name]
        k = bisect.bisect_right(into, at)
        if room[name] < 8 or k < len(into) and into[k] < at + room[name]:
            kept[name] = 'something goes into the middle of it'
            del needs[name]

    # The program may get longer, as if it had been linked so: what names its end is given the new one.
    end, named = elf.end(), names_of(elf, functions, elf.end()) if GROW and elf.slot() else None
    # The start-up code clears the memory up to the old end by quadwords, and may go past it.
    more = end + 64 + 127 & ~127
    if named:
        for name, *_ in named[0]:
            if needs.pop(name, None):
                kept[name] = 'it names where the program ends'

    # Where a function was, a jump to where it is now, if anything goes by its old address: the data,
    # the C, which takes a function's address as it was, and the machine code that stays.
    # A program from a disc, which may grow, may load more code from there that calls it by address.
    by_code, by_all = called(elf, functions, address)
    if GROW:
        by_all = set(address)
    for file in files.values():
        for line in file:
            if line.startswith('//'):
                continue
            by_all |= {named_at[t] for t in map(lambda m: int(m, 0), re.findall(r'\b(0x[0-9A-Fa-f]{6,}|[1-9]\d{6,})(?=u|l|\b)', line))
                       if t in named_at}
            by_all |= {n for n in re.findall(r'&(F_\w+)', line) if n in address}

    asked, held = set(), set()

    def hold():
        """Has the functions stay that one that stays calls with a value in a register they are known
        to leave alone, and all those call: the C of any may change it."""
        work = [n for n in functions if n not in needs and n not in asked]
        while work:
            name = work.pop()
            if name in asked:
                continue
            asked.add(name)
            for at in relies(elf, address[name], functions[name]['size'], changes):
                its = [named_at[at]]
                while its:
                    other = its.pop()
                    if other in held:
                        continue
                    held.add(other)
                    if needs.pop(other, None) is not None:
                        kept[other] = 'who calls it keeps a value in a register over the call'
                        work.append(other)
                    its += [named_at[t] for t in targets(elf, address[other], functions[other]['size']) if t in named_at]

    hold()

    # In their own places first; the rest where there is room, the largest first.
    align = lambda n, by: (n + by - 1) // by * by

    def place():
        """Where every piece goes, or the functions that have to stay for want of room."""
        placed, free, moved = {}, [], set()
        wanted = by_all.union(*(its for name, its in by_code.items() if name not in needs))
        left = []
        for name in sorted(needs, key=address.get):
            key, at = f'.text.{name}', address[name]
            start = at if name not in wanted else at + 8
            if size[key] <= room[name]:
                placed[key] = at
                start = at + size[key]
            else:
                moved.add(name)
            start, stop = align(start, 8), at + room[name]
            # What two next to each other leave is one place, with the padding between them.
            if left and start == align(at, 8) and at - left[-1][1] < 8 and not any(elf.read(left[-1][1], at - left[-1][1])):
                left[-1][1] = stop
            elif start < stop:
                left.append([start, stop])
        free += [(stop - start, start) for start, stop in left]
        if named:
            free.append((GROW, more))
        free.sort()

        def put(key, by):
            """Into the smallest place that is large enough."""
            for n in range(bisect.bisect(free, (size[key], 0)), len(free)):
                length, start = free[n]
                at = align(start, by)
                if at + size[key] <= start + length:
                    del free[n]
                    placed[key] = at
                    left = align(at + size[key], 8)
                    if left < start + length:
                        bisect.insort(free, (start + length - left, left))
                    return True
            return False

        for name in sorted(needs, key=lambda n: -size[f'.text.{n}']):
            its = [k for k in needs[name] if k[6:] not in address]
            for key in [*sorted(its, key=lambda k: -size[k]), f'.text.{name}']:
                if key not in placed and not put(key, 8 if key.startswith('.text.') else 16):
                    # The ones that take the most over their own place make the most room by staying:
                    # one of them, or a small part of many.
                    over = [n for n in moved if size[f'.text.{n}'] >= size[key]] or [name]
                    over.sort(key=lambda n: (room[n] - size[f'.text.{n}'], n))
                    return None, over[:1 + len(over) // 64], wanted
        return placed, [], wanted

    while True:
        placed, over, wanted = place()
        if placed is not None:
            break
        # The room of one that stays goes with it, so all of them are placed again.
        for name in over:
            kept[name] = 'there is no room for it'
            del needs[name]
        hold()

    script = ['OUTPUT_FORMAT("elf32-littlemips") ENTRY(_start) _start = 0;']
    script += [f'{name} = {at:#x};' for name, at in sorted(base.items())]
    script += [f'{name} = {at:#x};' for name, at in sorted(address.items()) if f'.text.{name}' not in placed]
    script.append('SECTIONS {')
    for key, at in sorted(placed.items(), key=lambda p: p[1]):
        file, section = where[key]
        script.append(f'  .p{at:x} {at:#x} : SUBALIGN(4) {{ {file}.o({section}) }}')
    script.append('  /DISCARD/ : { *(*) }\n}')
    with open(os.path.join(work, 'link.ld'), 'w', encoding='utf-8', newline='\n') as f:
        f.write('\n'.join(script) + '\n')
    done = run('ld', '-T', 'link.ld', '-o', 'linked.elf', *(f'{f}.o' for f in sorted(files)), cwd=work)
    if done.returncode:
        raise SystemExit(done.stderr[:2000])
    with open(os.path.join(work, 'linked.elf'), 'rb') as f:
        linked = f.read()
    at, (each, count, _) = struct.unpack_from('<I', linked, 32)[0], struct.unpack_from('<HHH', linked, 46)
    spans = []
    for n in range(count):
        head = struct.unpack_from('<10I', linked, at + n * each)
        if head[1] == 1 and head[2] & 2 and head[5]:
            spans.append((head[3], linked[head[4]:head[4] + head[5]]))
    if len(spans) != len(placed):
        raise SystemExit(f'{len(placed)} pieces were placed and {len(spans)} linked')
    for name in needs:
        elf.write(address[name], struct.pack('<I', 0xd) * (room[name] // 4))
    for name in needs:
        now = placed[f'.text.{name}']
        if now != address[name] and name in wanted:
            elf.write(address[name], struct.pack('<II', 2 << 26 | now >> 2 & 0x3ffffff, 0))
    grown = [(at, data) for at, data in sorted(spans) if at >= more]
    for at, data in sorted(spans):
        if at < more:
            elf.write(at, data)
    if grown:
        last = grown[-1][0] + len(grown[-1][1]) + 127 & ~127
        new = bytearray(last - more)
        for at, data in grown:
            new[at - more:at - more + len(data)] = data
        for _, high, low, past in named[0]:
            elf.write(high, struct.pack('<H', last + past + 0x8000 >> 16))
            elf.write(low, struct.pack('<H', last + past & 0xffff))
        for at in named[1]:
            elf.write(at, struct.pack('<I', last))
        elf.add(more, new)
        print(f'the program ends at {last:#x}, {last - end} bytes later')
    with open(out, 'wb') as f:
        f.write(elf.data)

    report = {name: {'at': f['addr'], 'size': f['size'], 'c': name in needs,
                     'new': size.get(f'.text.{name}'), 'moved': name in needs and placed[f'.text.{name}'] != address[name],
                     **({} if name in needs else {'why': kept.get(name, 'it was left out')})}
              for name, f in functions.items()}
    with open(os.path.join(directory, 'report.json'), 'w', encoding='utf-8', newline='\n') as f:
        json.dump(report, f, indent=1)
    total = sum(f['size'] for f in functions.values())
    bytes_of = sum(functions[n]['size'] for n in needs)
    print(f'{len(needs)} of {len(functions)} functions are C, {bytes_of} of {total} bytes ({100 * bytes_of // total}%); '
          f'{sum(r["moved"] for r in report.values())} moved')
    for why, n in collections.Counter(re.sub(r'\bF_\w+|\bra_\w+|\(.*\)|:.*', 'X', r['why']) for r in report.values() if 'why' in r).most_common():
        print(f'  {n} stay: {why}')


if __name__ == '__main__':
    if len(sys.argv) in (5, 6) and sys.argv[1] == 'build':
        build(*sys.argv[2:])
    else:
        raise SystemExit(__doc__)
