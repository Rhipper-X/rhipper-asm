"""The I/O processor's modules (IRX) of a PlayStation 2 ROM, to C and back.

module.py take ROM DIR           every module of the ROM as a file, twice as a PlayStation program:
                                 DIR/<name>.irx, DIR/<name>.a.exe and DIR/<name>.b.exe, loaded at
                                 two addresses, for `ras decompile`
module.py source DIR             the C of DIR/<name>.a and DIR/<name>.b as DIR/<name>.c: where the
                                 two differ is an address in the module
module.py build DIR              each DIR/<name>.c compiled and put into DIR/<name>.new
module.py rom ROM DIR OUT [NAME...]  the ROM with the new modules, or with those named

Needs PSn00bSDK's compiler; on Windows that of a WSL distribution.
  PSN00BSDK    where it is (/opt/psn00bsdk)
  WSL_DISTRO   the distribution that has it (the default one)
"""
import bisect
import json
import os
import re
import shlex
import struct
import subprocess
import sys

BASE = 0x80010000
APART = 0x100000
FLAGS = ('-std=gnu17 -march=r3000 -mabi=32 -mno-abicalls -msoft-float -G0 -Os -ffreestanding -fno-builtin '
         '-ffunction-sections -fno-jump-tables -mno-check-zero-division -fno-toplevel-reorder -fno-inline '
         '-fno-delete-null-pointer-checks -fno-ipa-cp -fno-ipa-sra -fno-ipa-ra -fno-ipa-pure-const '
         '-fno-ipa-icf -fno-ipa-modref -fno-reorder-functions -fno-merge-constants -w')
HALF, WORD, JUMP, HIGH, LOW = 1, 2, 4, 5, 6


def words(data, at, n):
    return struct.unpack_from(f'<{n}I', data, at)


class Module:
    """A module as it is in its file: one segment, loaded at 0, and what a loader changes in it."""

    def __init__(self, data):
        self.d = data
        assert data[:4] == b'\x7fELF'
        self.entry, self.phoff, self.shoff = words(data, 24, 3)
        phsize, phnum, _, shnum, shstr = struct.unpack_from('<5H', data, 42)
        heads = [words(data, self.phoff + n * phsize, 8) for n in range(phnum)]
        self.head = next(self.phoff + n * phsize for n, h in enumerate(heads) if h[0] == 1)
        _, self.off, _, _, self.size, self.memory = words(data, self.head, 6)
        self.sections = [list(words(data, self.shoff + n * 40, 10)) for n in range(shnum)]
        names = data[self.sections[shstr][4]:]
        self.names = [names[s[0]:names.index(b'\0', s[0])].decode() for s in self.sections]
        self.image = bytearray(data[self.off:self.off + self.size]) + bytes(self.memory - self.size)
        self.refs = self.references()

    def references(self):
        """(kind, place, target) of each address in the module; of one made in two halves the place
        is a pair of places, and a lower half that shares its upper one has none for that."""
        out, highs = [], []
        for s in self.sections:
            if s[1] != 9:
                continue
            for n in range(0, s[5], 8):
                at, info = words(self.d, s[4] + n, 2)
                w, = words(self.image, at, 1)
                kind = info & 255
                if kind == WORD:
                    out.append((WORD, at, w))
                elif kind == JUMP:
                    out.append((JUMP, at, (w & 0x3ffffff) << 2))
                elif kind == HIGH:
                    highs.append(at)
                elif kind == LOW:
                    low = (w & 0xffff ^ 0x8000) - 0x8000
                    target = low
                    for high in highs:
                        target = ((words(self.image, high, 1)[0] & 0xffff) << 16) + low
                        out.append((HIGH, (high, at), target & 0xffffffff))
                    if not highs:
                        out.append((LOW, (None, at), target & 0xffffffff))
                    highs = []
                elif kind == HALF:
                    out.append((LOW, (None, at), w & 0xffff))
                else:
                    raise SystemExit(f'relocation {kind} at {at:#x}')
        return out

    def loaded(self, base):
        m = bytearray(self.image)
        for kind, at, target in self.refs:
            apply(m, kind, at, target + base & 0xffffffff)
        return bytes(m)


def load(data, base):
    """The module of the file `data` in memory at `base`, by the steps the console's loader takes."""
    m = Module(data)
    image = m.image
    for s in m.sections:
        if s[1] != 9:
            continue
        n = 0
        while n < s[5]:
            at, kind = words(data, s[4] + n, 2)
            n += 8
            w, = words(image, at, 1)
            if kind == WORD:
                w += base
            elif kind == JUMP:
                w = w & 0xfc000000 | ((w & 0x3ffffff) * 4 + base >> 2) & 0x3ffffff
            elif kind == HALF:
                w = w & 0xffff0000 | w + base & 0xffff
            elif kind == HIGH:
                low, its = words(data, s[4] + n, 2)
                n += 8
                assert its == LOW
                v, = words(image, low, 1)
                target = ((w & 0xffff) << 16) + ((v & 0xffff ^ 0x8000) - 0x8000) + base
                w = w & 0xffff0000 | (target + 0x8000 >> 16) & 0xffff
                struct.pack_into('<I', image, low, v & 0xffff0000 | target & 0xffff)
            struct.pack_into('<I', image, at, w & 0xffffffff)
    return bytes(image)


def apply(m, kind, at, target):
    """Has the instructions or the word at `at` name `target`."""
    if kind == WORD:
        struct.pack_into('<I', m, at, target)
    elif kind == JUMP:
        w, = words(m, at, 1)
        struct.pack_into('<I', m, at, w & 0xfc000000 | target >> 2 & 0x3ffffff)
    else:
        high, low = at
        if high is not None:
            struct.pack_into('<H', m, high, (target + 0x8000 >> 16) & 0xffff)
        struct.pack_into('<H', m, low, target & 0xffff)


def directory(rom):
    """The ROM's files: name, offset, size, and the size of what is said of each."""
    at = rom.index(b'RESET\0\0\0\0\0')
    offset, out = 0, []
    while rom[at]:
        name = rom[at:at + 10].rstrip(b'\0').decode()
        about, size = struct.unpack_from('<HI', rom, at + 10)
        out.append((name, offset, size, about))
        offset += size + 15 & ~15
        at += 16
    return out


def is_module(data):
    return data[:4] == b'\x7fELF' and struct.unpack_from('<H', data, 16)[0] == 0xff80


def take(rom, out):
    os.makedirs(out, exist_ok=True)
    for name, offset, size, _ in directory(rom):
        data = rom[offset:offset + size]
        if not is_module(data):
            continue
        m = Module(data)
        open(f'{out}/{name}.irx', 'wb').write(data)
        for which, base in (('a', BASE), ('b', BASE + APART)):
            image = m.loaded(base)
            image += bytes(-len(image) % 2048)
            head = bytearray(2048)
            head[:8] = b'PS-X EXE'
            struct.pack_into('<4I', head, 16, base + m.entry, 0, base, len(image))
            struct.pack_into('<I', head, 48, 0x801ffff0)
            open(f'{out}/{name}.{which}.exe', 'wb').write(head + image)
        print(name)


# The C of a module

TOKEN = re.compile(r'//[^\n]*|/\*.*?\*/|0[xX][0-9A-Fa-f]+[uUlL]*|\d+[uUlL]*|\w+|\s+|.', re.S)
MARK = re.compile(r'^// (0x[0-9a-f]+)$', re.M)
NUMBER = re.compile(r'\d')


def near(name):
    """A name of the program loaded higher as the other has it."""
    def lower(m):
        at = int(m.group(), 16)
        if at < BASE + APART:
            return m.group()
        return f'{at - APART:08X}' if re.search('[A-F]', m.group()) else f'{at - APART:08x}'
    return re.sub(r'80[0-9A-Fa-f]{6}', lower, name)


def functions(text):
    """The C of each function by its address."""
    marks = list(MARK.finditer(text))
    ends = [m.start() for m in marks[1:]] + [len(text)]
    return {int(m.group(1), 16): text[m.end():end] for m, end in zip(marks, ends)}


def symbolic(a, b, limit, titles):
    """One function's C with its addresses named, those of functions by `titles`, or None where the
    two tell different things."""
    xs = [t for t in TOKEN.findall(a) if not t.isspace() and t[:2] not in ('//', '/*')]
    ys = [t for t in TOKEN.findall(b) if not t.isspace() and t[:2] not in ('//', '/*')]
    if len(xs) != len(ys):
        return None
    out = []
    for x, y in zip(xs, ys):
        if x == y:
            out.append(x)
        elif NUMBER.match(x) and NUMBER.match(y):
            v = [int(t.rstrip('uUlL'), 0) for t in (x, y)]
            if v[0] - v[1] == APART and out and out[-1] == '-':
                # A sum with an address in the upper half of memory is written as a difference.
                out[-1], v = '+', [2 ** 32 - n for n in v]
            if v[1] - v[0] != APART or not BASE <= v[0] <= BASE + limit:
                return None
            # A function goes by its name: it may be put elsewhere.
            out.append(f'((u32){titles[v[0]]})' if v[0] in titles else f'AT({v[0] - BASE:#x})')
        elif x == near(y):
            out.append(x)
        else:
            return None
    text, line = '', 0
    for t in out:
        joined = text[-1:].isalnum() or text[-1:] == '_'
        # The marks of an operator stay together: only names and numbers are told apart.
        text += (' ' if joined and (t[0].isalnum() or t[0] == '_') else '') + t
        line += len(t)
        if t in ';{}' and line > 60:
            text, line = text + '\n', 0
    return text


def source(where):
    for name in names(where, '.irx'):
        try:
            made(where, name)
        except FileNotFoundError:
            print(f'{name}: there is no C of it')


def made(where, name):
    m = Module(open(f'{where}/{name}.irx', 'rb').read())
    a, b = [functions(open(f'{where}/{name}.{w}/program.c', encoding='utf-8').read()) for w in 'ab']
    header = open(f'{where}/{name}.a/program.h', encoding='utf-8').read()
    titles = {int(line.split()[0], 16): line.split()[2] for line in open(f'{where}/{name}.a/functions.txt')}
    text, kept, unlike = [], [], 0
    for at, c in a.items():
        other = b.get(at + APART)
        c = other and symbolic(c, other, m.memory, titles)
        if c is None:
            unlike += 1
            continue
        kept.append(at - BASE)
        text.append(f'\n// {at - BASE:#x}\n{c}\n')
    with open(f'{where}/{name}.c', 'w', encoding='utf-8', newline='\n') as f:
        f.write(header + '\n/* What is at an address of the module, wherever it is loaded. */\n'
                'extern u8 ra_module[] __attribute__((aligned(16)));\n#define AT(offset) ((u32)&ra_module[offset])\n'
                '/* The register no module changes: a thread is given its maker\'s. */\n'
                'register u8 *ra_gp_is __asm__("$28");\n#define ra_gp (*ra_gp_is)\n' + ''.join(text))
    print(f'{name}: {len(kept)} functions' + (f', {unlike} left out' if unlike else ''))


def names(where, ending):
    return sorted(f[:-len(ending)] for f in os.listdir(where) if f.endswith(ending))


# The machine code of the C

def there(path):
    path = os.path.abspath(path)
    if os.name == 'nt':
        path = path.replace('\\', '/')
        path = '/mnt/' + path[0].lower() + path[2:]
    return path


def shell(where, name, script):
    path = os.path.join(where, name)
    with open(path, 'w', newline='\n') as f:
        f.write(f'cd {shlex.quote(there(where))} || exit 1\n' + script)
    command = ['bash', there(path)]
    if os.name == 'nt':
        distro = os.environ.get('WSL_DISTRO')
        command = ['wsl'] + (['-d', distro] if distro else []) + ['--exec'] + command
    r = subprocess.run(command, capture_output=True, text=True, errors='replace', stdin=subprocess.DEVNULL)
    if r.returncode:
        raise SystemExit((r.stdout + r.stderr)[-3000:])


class Object:
    """What an object file has of each function: its code, and the names in it."""

    def __init__(self, data):
        shoff, = words(data, 32, 1)
        shnum, shstr = struct.unpack_from('<2H', data, 48)
        sections = [words(data, shoff + 40 * n, 10) for n in range(shnum)]
        name = lambda table, at: data[table + at:data.index(b'\0', table + at)].decode()
        titles = [name(sections[shstr][4], s[0]) for s in sections]
        symbols = []
        for s in sections:
            if s[1] == 2:
                strings = sections[s[6]][4]
                for n in range(0, s[5], 16):
                    at, value, _, info, _, of = struct.unpack_from('<3I2BH', data, s[4] + n)
                    symbols.append((name(strings, at), value, of, info & 15))
        self.code, self.refs, self.lost = {}, {}, {}
        for s, title in zip(sections, titles):
            if title.startswith('.text.'):
                self.code[title[6:]] = bytearray(data[s[4]:s[4] + s[5]])
                self.refs.setdefault(title[6:], [])
        for s in sections:
            if s[1] != 9 or not titles[s[7]].startswith('.text.'):
                continue
            of = titles[s[7]][6:]
            # The last upper half of each name, for the lower ones that share it.
            code, highs, uppers = self.code[of], [], {}
            for n in range(0, s[5], 8):
                at, info = words(data, s[4] + n, 2)
                symbol, value, index, kind = symbols[info >> 8]
                w, = words(code, at, 1)
                if kind == 3:
                    # In the function itself, or in a part of the object that is no function.
                    symbol = titles[index][6:] if titles[index].startswith('.text.') else None
                if symbol is None:
                    self.lost[of] = titles[index]
                    continue
                if info & 255 == WORD:
                    self.refs[of].append((WORD, at, symbol, value * (kind == 3) + w))
                elif info & 255 == JUMP:
                    self.refs[of].append((JUMP, at, symbol, value * (kind == 3) + ((w & 0x3ffffff) << 2)))
                elif info & 255 == HIGH:
                    highs.append((at, symbol))
                elif info & 255 == LOW:
                    low = (w & 0xffff ^ 0x8000) - 0x8000
                    mine = [h for h, its in highs if its == symbol]
                    highs = [h for h in highs if h[1] != symbol]
                    for k, h in enumerate(mine):
                        upper = (words(code, h, 1)[0] & 0xffff) << 16
                        uppers.setdefault(symbol, set()).add(upper)
                        half = at
                        if k:
                            # A loader changes a lower half with each upper one it goes with: the
                            # second has one of its own, which nothing reads.
                            half = len(code)
                            code += bytes(4)
                        self.refs[of].append((HIGH, (h, half), symbol, value * (kind == 3) + upper + low))
                    if not mine:
                        # The compiler had it with an upper half before, which it does not say: any
                        # that makes a place in the module does, as only this half is written.
                        places = {u + low for u in uppers.get(symbol, ())}
                        within = [p for p in places if p >= 0]
                        if within and not any(-256 <= p < 0 for p in places):
                            self.refs[of].append((LOW, (None, at), symbol, value * (kind == 3) + within[0]))
                        else:
                            self.lost[of] = f'half of the address of {symbol}'
                else:
                    self.lost[of] = f'a relocation of kind {info & 255}'


def build(where):
    every = names(where, '.c')
    prefix = os.environ.get('PSN00BSDK', '/opt/psn00bsdk') + '/bin/mipsel-none-elf-gcc'
    script = f'export CC={shlex.quote(prefix)} FLAGS={shlex.quote(FLAGS)}\n'
    script += '[ -x "$CC" ] || { echo "there is no compiler at $CC"; exit 1; }\nrm -f ' + ' '.join(f'{n}.o' for n in every) + '\n'
    script += 'printf "%s\\n" ' + ' '.join(every) + ' | xargs -P "$(nproc)" -I{} bash -c \'"$CC" $FLAGS -c {}.c -o {}.o 2>{}.log\'\nexit 0\n'
    shell(where, 'compile.sh', script)
    report = {}
    for name in every:
        if not os.path.exists(f'{where}/{name}.o'):
            print(f'{name}: its C does not compile: {open(f"{where}/{name}.log").read()[:300]}')
            continue
        m = Module(open(f'{where}/{name}.irx', 'rb').read())
        known = {}
        for line in open(f'{where}/{name}.a/functions.txt'):
            at, size, title = line.split()[:3]
            known[title] = (int(at, 16) - BASE, int(size))
        # The first module is put into memory by the ROM's start, which knows its places.
        new, report[name] = link(m, known, Object(open(f'{where}/{name}.o', 'rb').read()), name == 'SYSMEM')
        open(f'{where}/{name}.new', 'wb').write(new)
        said = report[name]
        print(f'{name}: {len(said["c"])} of {len(known)} functions are C, {said["bytes"]} of {said["of"]} bytes; '
              f'{len(m.d):#x} bytes are {len(new):#x} now, {m.memory:#x} in memory {said["memory"]:#x}'
              + ''.join(f'\n  {n} stays: {why}' for n, why in said['stay'].items()))
    with open(f'{where}/report.json', 'w') as f:
        json.dump(report, f, indent=1)


def link(m, known, made, fixed=False, left=None):
    """The module with the functions of the C in place of its own, but for those `left`; a `fixed`
    one has nothing put before it."""
    starts = {at: n for n, (at, _) in known.items()}
    stay = dict(left or {})
    ours = {n for n in made.code if n in known}
    for n, why in made.lost.items():
        stay[n] = why
    for n in ours:
        for _, _, symbol, _ in made.refs[n]:
            if symbol != 'ra_module' and symbol not in known:
                stay.setdefault(n, f'it wants {symbol}')
    order = sorted((at, size, n) for n, (at, size) in known.items())
    begins = [at for at, _, _ in order]

    def inside(at):
        """The function that has the byte at `at`."""
        k = bisect.bisect_right(begins, at) - 1
        return order[k][2] if k >= 0 and at < order[k][0] + order[k][1] else None

    # What of the code that stays goes into the middle of a function has it stay as well.
    while True:
        ours -= set(stay)
        gone = len(stay)
        for at, size, n in order:
            if n in ours:
                continue
            for k in range(at, at + size, 4):
                w, = words(m.image, k, 1)
                op = w >> 26
                if op in (1, 4, 5, 6, 7):
                    to = k + 4 + ((w & 0xffff ^ 0x8000) - 0x8000) * 4
                    of = inside(to)
                    if of in ours:
                        stay.setdefault(of, f'{n} goes on in it')
            last, = words(m.image, at + size - 8, 1) if size >= 8 else (0,)
            after = starts.get(at + size)
            ends = last >> 26 in (2,) or last >> 16 == 0x1000 or last & 0xfc00003f == 8 or last & 0xfc00003f == 0xc
            if size >= 8 and not ends and after in ours and last != 0:
                stay.setdefault(after, f'{n} may run on into it')
        for kind, at, target in m.refs:
            of = inside(target)
            place = at if isinstance(at, int) else at[1]
            if of in ours and target != known[of][0] and kind != WORD and inside(place) not in ours:
                stay.setdefault(of, f'{inside(place)} names what is in it')
        if len(stay) == gone:
            break

    image, free = bytearray(m.image), []
    for at, size, n in order:
        if n in ours:
            image[at:at + size] = struct.pack('<I', 13) * (size // 4)
            if free and free[-1][1] == at:
                free[-1][1] = at + size
            else:
                free.append([at, at + size])
    # What does not fit where a function was goes before all of the module, which moves up as one:
    # what an address means stays beyond doubt, and the memory after it stays out of the file.
    places, before, front = {}, {}, 0
    for n in sorted(ours, key=lambda n: -len(made.code[n])):
        size = len(made.code[n])
        spots = [r for r in free if r[1] - r[0] >= size]
        if spots:
            spot = min(spots, key=lambda r: r[1] - r[0])
            places[n] = spot[0]
            spot[0] += size
        elif fixed:
            # It keeps its own code, and with it what others were to have of its place.
            return link(m, known, made, fixed, {**(left or {}), n: 'its C is longer, and the module stands where it does'})
        else:
            before[n] = front
            front += size
    # As far as a module is aligned where it is loaded: halves of addresses that share one still do.
    up = front + 255 & ~255
    image = bytearray(up) + image
    places = {**{n: at + up for n, at in places.items()}, **before}

    def moved(place, by):
        return place + by if isinstance(place, int) else tuple(None if p is None else p + by for p in place)

    def now(target):
        """Where that is now. What a loader has before a module stays right before it."""
        target &= 0xffffffff
        return target if target >> 31 else target + up

    refs = []
    old = {known[n][0]: at for n, at in places.items()}
    for kind, at, target in m.refs:
        if inside(at if isinstance(at, int) else at[1]) not in ours:
            refs.append((kind, moved(at, up), old.get(target, now(target))))
    for n, at in places.items():
        code = made.code[n]
        image[at:at + len(code)] = code
        for kind, place, symbol, more in made.refs[n]:
            # The compiler counts from the module's start as it likes: that is never a function.
            of = 0 if symbol == 'ra_module' else known[symbol][0]
            refs.append((kind, moved(place, at), now(more) if symbol == 'ra_module' else old.get(of, of + up) + more))
    for kind, at, target in refs:
        apply(image, kind, at, target & 0xffffffff)
    entry = old.get(m.entry, m.entry + up)
    new = write(m, image[:up + m.size], len(image), refs, entry, up)
    # Loaded anywhere, it is the module that was meant.
    for base in (0, 0x12300, 0x8f00):
        want = bytearray(image)
        for kind, at, target in refs:
            apply(want, kind, at, target + base & 0xffffffff)
        assert load(new, base) == bytes(want), f'loaded at {base:#x} it is another'
    return new, {'c': sorted(ours), 'stay': stay, 'bytes': sum(known[n][1] for n in ours), 'of': sum(s for s, _ in
                 [(s, 0) for _, s in known.values()]), 'memory': len(image), 'places': {n: at for n, at in places.items()}}


def write(m, image, memory, refs, entry, up):
    """The file of a module: its head, its one segment, the names of its sections, and its addresses,
    all of them with the first of its tables. `up` bytes are new before what it had."""
    table = b''
    # An upper half is followed by its lower one.
    for kind, at, _ in refs:
        if isinstance(at, int):
            table += struct.pack('<2I', at, kind)
        else:
            # A lower half on its own is one the console's loader passes over.
            table += b'' if at[0] is None else struct.pack('<2I', at[0], HIGH)
            table += struct.pack('<2I', at[1], HALF if at[0] is None else LOW)
    d = bytearray(m.d[:m.off]) + image
    first = min(n for n, s in enumerate(m.sections) if s[1] == 9)
    sections = [list(s) for s in m.sections]
    for n, s in enumerate(sections):
        if s[1] in (2, 3) or s[1] == 9:
            data = table if n == first else b'' if s[1] == 9 else m.d[s[4]:s[4] + s[5]]
            d += bytes(-len(d) % 4)
            s[4], s[5] = len(d), len(data)
            d += data
        elif m.names[n] == '.text':
            s[5] += up
        elif s[1] in (1, 8):
            s[3], s[4] = s[3] + up, s[4] + up
    d += bytes(-len(d) % 4)
    struct.pack_into('<I', d, 32, len(d))
    d += b''.join(struct.pack('<10I', *s) for s in sections)
    struct.pack_into('<I', d, 24, entry)
    struct.pack_into('<2I', d, m.head + 16, len(image), memory)
    about = m.sections[m.names.index('.iopmod')][4]
    name, start, gp, text = words(d, about, 4)
    none = 0xffffffff
    struct.pack_into('<4I', d, about, name if name == none else name + up, start if start == none else entry,
                     gp + up, text + up)
    return bytes(d)


# The ROM

# Below this only what a file leaves of its place is free; from there on all of them move up, to the
# one gap before what is last.
CLOSE = 0x80000


def rom(original, where, out, only):
    files = directory(original)
    about = {}
    extra, = [offset for name, offset, _, _ in files if name == 'EXTINFO']
    for name, _, _, size in files:
        about.setdefault(name, []).append(original[extra:extra + size])
        extra += size
    new = {}
    for name, offset, size, _ in files:
        data = original[offset:offset + size]
        path = f'{where}/{name}.new'
        if os.path.exists(path) and (not only or name in only):
            data = open(path, 'rb').read()
        new.setdefault(name, []).append(data)
    pads = [n for n, f in enumerate(files) if f[0] == '-']
    order, moved, last = [], [], len(files) - 1
    seen = {}
    for n, (name, offset, size, _) in enumerate(files):
        k = seen[name] = seen.get(name, -1) + 1
        room = files[n + 1][1] - offset if n < last else size
        data = new[name][k]
        if n in pads:
            if n != pads[-1]:
                order.append((name, offset, original[offset:offset + size], k))
            else:
                order += [(f, None, d, i) for f, d, i in moved]
                order.append((name, None, None, k))
        elif offset < CLOSE and len(data) > room:
            # What is before it takes its place along: a module's end is where its tables say.
            moved.append((name, data, k))
            before = order[-1]
            order[-1] = before[:2] + (before[2] + bytes(files[n + 1][1] - before[1] - len(before[2])), before[3])
        elif offset < CLOSE or n == last:
            order.append((name, offset, data if len(data) <= size else data, k))
        else:
            order.append((name, None, data, k))
    image, at, table, abouts = bytearray(len(original)), 0, b'', b''
    final = files[last][1]
    for n, (name, offset, data, k) in enumerate(order):
        if data is None:
            assert at <= final, f'{at - final:#x} bytes too many'
            data = bytes(final - at)
        if offset is not None:
            assert at <= offset, name
            # The file before has the bytes between.
            if at < offset:
                fixed = struct.unpack_from('<I', table, len(table) - 4)[0] + offset - at
                table = table[:-4] + struct.pack('<I', fixed)
                at = offset
        size = len(data)
        image[at:at + size] = data
        said = about[name][k]
        table += name.encode().ljust(10, b'\0') + struct.pack('<HI', len(said), size)
        abouts += said
        at = at + size + 15 & ~15
    start = original.index(b'RESET\0\0\0\0\0')
    _, info, room, _ = next(f for f in files if f[0] == 'EXTINFO')
    assert len(abouts) <= room and len(image) == len(original)
    image[start:start + len(table) + 16] = table + bytes(16)
    image[info:info + len(abouts)] = abouts
    check = {f[0]: f for f in directory(image)}
    for name, _, data, _ in order:
        if name != '-' and data is not None and name not in ('ROMDIR', 'EXTINFO'):
            _, offset, size, _ = check[name]
            assert image[offset:offset + len(data)] == data, name
    open(out, 'wb').write(image)
    print(f'{len(moved)} modules moved up, {final - next(f[1] for f in directory(image)[::-1] if f[0] == "-"):#x} bytes left')


def main():
    if len(sys.argv) < 3:
        raise SystemExit(__doc__)
    what, *rest = sys.argv[1:]
    if what == 'take':
        take(open(rest[0], 'rb').read(), rest[1])
    elif what == 'source':
        source(rest[0])
    elif what == 'build':
        build(rest[0])
    elif what == 'rom':
        rom(open(rest[0], 'rb').read(), rest[1], rest[2], set(rest[3:]))
    else:
        raise SystemExit(__doc__)


if __name__ == '__main__':
    main()
