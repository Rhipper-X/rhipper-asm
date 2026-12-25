"""Finds a place for each function of the C: `pack` in a BIOS, `pack_program` in a program.

What the C replaces is one free area; a function whose address something else holds (a table, code
that stays, a constant of the C) is at that address, or a jump to it is.
"""
import random
import re
import struct

# What the kernel reads before it writes it: the copy of the kernel goes on into the shell's start,
# and the first seed of its random numbers is a word of that.
KEPT = (0x80030b10,)

# What programs read or change of the kernel's own instructions, as far as it is known: from the
# entry of B0(5Bh), ChangeClearPad, and the entry of A0(9Dh), GetConf, whose first two instructions
# are taken apart for the address they make. A function with one of these keeps the ROM's bytes.
PATCHED = {'B0:5B': (0x3d8, 0x4dc, 0x594, 0x62c, 0x7a0, 0x884, 0x894, 0x9c8, 0x1988), 'A0:9D': (0,)}


def patched(known, entries):
    out = set()
    for call, offsets in PATCHED.items():
        for at in offsets:
            at += entries[call] & 0x1fffffff
            out |= {n for n, (start, size) in known.items() if start & 0x1fffffff <= at < (start & 0x1fffffff) + size}
    return out


def segment(at):
    return 'kernel' if at < 0x80010000 else 'shell' if at < 0xa0000000 else 'rom'


def offset(at):
    p = at & 0x1fffffff
    if p >= 0x1fc00000:
        return p - 0x1fc00000
    return p - 0x500 + 0x10000 if p < 0x10000 else p - 0x30000 + 0x18000


def address(off):
    """Where the byte of the ROM runs."""
    if off < 0x10000:
        return 0xbfc00000 + off
    if off < 0x18000:
        return 0x80000500 + off - 0x10000
    if off < 0x18000 + 0x40000:
        return 0x80030000 + off - 0x18000
    return 0xbfc00000 + off


def holders(known, sizes, rom, sources):
    """The functions whose address is held somewhere the C is not."""
    ours = {at & 0x1fffffff: name for name, (at, _) in known.items() if name in sizes}
    replaced = bytearray(len(rom))
    for name in sizes:
        at, was = known[name]
        replaced[offset(at):offset(at) + was] = b'\1' * was
    held = {}
    words = struct.unpack(f'<{len(rom) // 4}I', rom)
    for n, w in enumerate(words):
        if replaced[4 * n]:
            continue
        op = w >> 26
        if w >> 29 in (0, 4, 5) and w & 3 == 0 and w & 0x1fffffff in ours and w > 0x500:
            held.setdefault(ours[w & 0x1fffffff], 'data')
        if op in (2, 3):
            to = (address(4 * n) & 0xf0000000 | (w & 0x3ffffff) << 2) & 0x1fffffff
            if to in ours:
                held[ours[to]] = 'jump'
        if op == 15:
            reg = w >> 16 & 31
            for later in words[n + 1:n + 9]:
                if later >> 26 in (9, 13) and later >> 21 & 31 == reg:
                    low = later & 0xffff
                    if later >> 26 == 9 and low >= 0x8000:
                        low -= 0x10000
                    to = ((w & 0xffff) << 16) + low & 0x1fffffff
                    if to in ours:
                        held.setdefault(ours[to], 'made')
                    break
    for text in sources:
        for m in re.finditer(r'\b(0x[0-9A-Fa-f]+|\d{4,})u?\b', text):
            n = int(m.group(1), 0)
            if n >> 29 in (0, 4, 5) and n & 0x1fffffff in ours and n > 0x500 and text[max(0, m.start() - 3):m.start()] not in ('/* ', '// '):
                held.setdefault(ours[n & 0x1fffffff], 'constant')
    return held


def pack(known, sizes, rom, sources):
    """One without room stays the ROM's where it is, so its place is not free for the others."""
    places, stubs, without, all_held = {}, {}, [], {}
    for part in ('kernel', 'shell', 'rom'):
        own = {n: s for n, s in sizes.items() if segment(known[n][0]) == part}
        while own:
            held = holders(known, {n: s for n, s in sizes.items() if n not in without}, rom, sources)
            got = tries(known, own, {n: w for n, w in held.items() if n in own})
            if not got[2]:
                places.update(got[0])
                stubs.update(got[1])
                all_held.update(got[3])
                break
            without += got[2]
            for name in got[2]:
                del own[name]
    return places, stubs, without, all_held


def tries(known, sizes, held):
    # Those that find no room go first the next time.
    first, best = [], None
    for _ in range(40):
        got = attempt(known, sizes, held, first)
        if best is None or len(got[2]) < len(best[2]):
            best = got
        if all(n in first or known[n][1] < 8 for n in got[2]):
            break
        first = [n for n in got[2] if n not in first] + first
    # Then other orders, for what is still without.
    dice = random.Random(1)
    for _ in range(150):
        if all(known[n][1] < 8 for n in best[2]):
            break
        got = attempt(known, sizes, held, first, dice)
        if len(got[2]) < len(best[2]):
            best = got
    return best


def attempt(known, sizes, held, first, dice=None):
    # The free stretches, without the jumps of those whose address is held.
    areas = []
    for name in sorted(sizes, key=lambda n: known[n][0]):
        at, was = known[name]
        if areas and areas[-1][1] == at:
            areas[-1][1] = at + was
        else:
            areas.append([at, at + was])
    fixed = {known[n][0]: n for n in held if known[n][1] >= 8}
    free = []
    for start, end in areas:
        at = start
        for pin in sorted(p for p in fixed if start <= p < end):
            if pin > at:
                free.append((at, pin))
            at = pin + 8
        if end > at:
            free.append((at, end))
    for kept in KEPT:
        for n, (a, b) in enumerate(free):
            if a <= kept < b:
                free[n:n + 1] = [r for r in ((a, kept), (kept + 4, b)) if r[1] > r[0]]
                break
    places, stubs, left = {}, {}, []
    small = [n for n in held if known[n][1] < 8]

    def take(at, size):
        """Takes [at, at + size) out of the free stretches if all of it is free."""
        for n, (a, b) in enumerate(free):
            if a <= at and at + size <= b:
                free[n:n + 1] = [r for r in ((a, at), (at + size, b)) if r[1] > r[0]]
                return True
        return False

    def fill(name, size, pinned):
        at = known[name][0]
        if pinned:
            if size <= 8 or take(at + 8, size - 8):
                return at
        elif take(at, size):
            return at
        spots = [r for r in free if segment(r[0]) == segment(at) and r[1] - r[0] >= size]
        if not spots:
            return None
        spot = min(spots, key=lambda r: r[1] - r[0])
        take(spot[0], size)
        return spot[0]

    for name in sorted(sizes, key=lambda n: (n not in first, -sizes[n] * (dice.uniform(0.6, 1.4) if dice else 1))):
        pinned = name in held and known[name][1] >= 8
        at = None if name in small and sizes[name] > known[name][1] else fill(name, sizes[name], pinned)
        if at is None:
            left.append(name)
            continue
        places[name] = at
        if at != known[name][0] and pinned:
            stubs[known[name][0]] = at
    return places, stubs, left, held


def blank(known, sizes, rom, calls):
    """The program without the calls of the functions that stay: they are led to the new places."""
    rom = bytearray(rom)
    for name in known:
        if name not in sizes:
            for at, _ in calls(name, rom):
                rom[offset(at):offset(at) + 4] = bytes(4)
    return bytes(rom)


def fit(known, sizes, held):
    """Every function where the freed code has room, the largest first; those without room, and the
    jumps where an address is held and the function is not."""
    free = []
    for name in sorted(sizes, key=lambda n: known[n][0]):
        at, was = known[name]
        if free and free[-1][1] == at:
            free[-1][1] = at + was
        else:
            free.append([at, at + was])

    def cut(at, size):
        for n, (x, y) in enumerate(free):
            if x <= at and at + size <= y:
                free[n:n + 1] = [r for r in ([x, at], [at + size, y]) if r[1] > r[0]]
                return True
        return False

    places, stubs, left = {}, {}, []
    pins = [n for n in held if n in sizes]
    # The smaller ones stay where their address is held; of a larger one a jump does.
    for name in pins:
        at, was = known[name]
        if sizes[name] <= max(was, 8):
            if cut(at, sizes[name]):
                places[name] = at
            else:
                left.append(name)
        elif was < 8 or not cut(at, 8):
            left.append(name)
        else:
            stubs[at] = name
    for name in sorted((n for n in sizes if n not in places and n not in left), key=lambda n: -sizes[n]):
        spots = [r for r in free if r[1] - r[0] >= sizes[name]]
        if not spots:
            left.append(name)
            continue
        spot = min(spots, key=lambda r: r[1] - r[0])
        places[name] = spot[0]
        cut(spot[0], sizes[name])
    return places, {at: places[n] for at, n in stubs.items() if n in places}, left


def pack_program(known, sizes, rom, sources, calls):
    """The C is larger than what it replaces, so the ones that grew the most stay, until the others
    fit."""
    sizes, without = dict(sizes), []
    while True:
        held = holders(known, sizes, blank(known, sizes, rom, calls), sources)
        places, stubs, left = fit(known, sizes, held)
        if not left:
            return places, stubs, held
        short = sum(sizes[n] for n in left)
        gained = 0
        for name in sorted(sizes, key=lambda n: known[n][1] - sizes[n]):
            if gained and gained >= short / 3:
                break
            gained += max(sizes[name] - known[name][1], 1)
            without.append(name)
            del sizes[name]
