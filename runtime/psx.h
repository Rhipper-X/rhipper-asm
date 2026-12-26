// The PlayStation's BIOS as the C port of a console program calls it: the console's TTY calls the
// lift names `ra_bios_<name>` (`printf`, `std_out_putchar`, `std_out_puts`, `exit`), answered as the
// interpreter's host answers them, and the console's memory at the addresses the program uses.
//
// The port keeps the program's 32-bit pointers in a 64-bit process whose address space ends at
// 4 GB (the driver's cage): RAM is mapped at its kseg0 address, `0x80000000`, the scratchpad and the
// I/O ports at theirs, and a pointer of the program is the host's pointer to the same byte.
//
// Every source sees the declarations (`rhipper.h` includes this header under `RA_PSX`); the
// driver defines `RA_PSX_RUNTIME` and takes the definitions.
#ifndef RHIPPER_PSX_H
#define RHIPPER_PSX_H

#include <stdint.h>

// `printf(format, ...)`: the arguments past `a3` are the caller's words from 16 bytes above its
// stack pointer, `sp`. The number of bytes written.
uint64_t ra_bios_printf(uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t sp);
void ra_bios_std_out_putchar(uint64_t c);
void ra_bios_std_out_puts(uint64_t text);
void ra_bios_exit(uint64_t code);

#ifdef RA_PSX_RUNTIME

// The console's memory the program addresses: main RAM through kseg0, the scratchpad and the page
// of the I/O ports, each mapped where the program's own pointers point.
static const struct {
    uintptr_t at;
    size_t size;
} psx_regions[] = {{0x80000000u, 0x200000u}, {0x1f800000u, 0x10000u}, {0xbf800000u, 0x10000u}};

// The text the BIOS writes, grown as it is formatted.
struct psx_text {
    char *bytes;
    size_t len, cap;
};

static void psx_put(struct psx_text *t, const char *bytes, size_t n) {
    if (t->len + n > t->cap) {
        size_t cap = t->cap ? t->cap : 64;
        while (cap < t->len + n) cap *= 2;
        char *grown = (char *)realloc(t->bytes, cap);
        if (!grown) return;
        t->bytes = grown;
        t->cap = cap;
    }
    memcpy(t->bytes + t->len, bytes, n);
    t->len += n;
}

static void psx_repeat(struct psx_text *t, char c, size_t n) {
    for (; n; n--) psx_put(t, &c, 1);
}

// A pointer of the program: its low word, which a sign-extending register widened.
static const char *psx_guest(uint64_t address) {
    return (const char *)(uintptr_t)(uint32_t)address;
}

// The console's TTY: the host's standard output, written through as it comes.
static void psx_tty(const char *bytes, size_t n) {
    fwrite(bytes, 1, n, stdout);
    fflush(stdout);
}

// The arguments of a `printf` in the order the program passed them: `a1` to `a3`, then the words of
// the caller's stack from 16 bytes above its stack pointer.
struct psx_args {
    uint32_t regs[3];
    uint32_t sp;
    unsigned used;
};

static uint32_t psx_next(struct psx_args *a) {
    unsigned k = a->used++;
    if (k < 3) return a->regs[k];
    uint32_t word;
    memcpy(&word, (const void *)(uintptr_t)(uint32_t)(a->sp + 16u + 4u * (k - 3)), sizeof word);
    return word;
}

// A width or a precision: `*` takes the next argument, digits are read, none is zero.
static size_t psx_number(const char **f, struct psx_args *args) {
    if (**f == '*') {
        (*f)++;
        return psx_next(args);
    }
    size_t n = 0;
    for (; **f >= '0' && **f <= '9'; (*f)++) n = n * 10 + (size_t)(**f - '0');
    return n;
}

// The digits of `value` in `radix`, at the end of `buffer`: where they start.
static const char *psx_digits(char *end, uint32_t value, uint32_t radix, int upper) {
    const char *set = upper ? "0123456789ABCDEF" : "0123456789abcdef";
    char *at = end;
    do {
        *--at = set[value % radix];
        value /= radix;
    } while (value);
    return at;
}

// The conversions of integers, characters and strings over 32-bit arguments, as the console's
// BIOS formats them.
static void psx_format(struct psx_text *out, const char *f, struct psx_args *args) {
    while (*f) {
        char c = *f++;
        if (c != '%') {
            psx_put(out, &c, 1);
            continue;
        }
        int left = 0, zero = 0, plus = 0, space = 0, alt = 0;
        for (;; f++) {
            if (*f == '-') left = 1;
            else if (*f == '0') zero = 1;
            else if (*f == '+') plus = 1;
            else if (*f == ' ') space = 1;
            else if (*f == '#') alt = 1;
            else break;
        }
        size_t width = psx_number(&f, args);
        int precise = 0;
        size_t precision = 0;
        if (*f == '.') {
            f++;
            precise = 1;
            precision = psx_number(&f, args);
        }
        while (*f == 'l' || *f == 'h' || *f == 'z') f++;
        if (!*f) break;
        char conversion = *f++;
        const char *sign = "";
        char buffer[16];
        char *end = buffer + sizeof buffer;
        const char *body = end;
        size_t lead = 0;  // the zeros a precision puts before the digits
        int numeric = 1;
        switch (conversion) {
        case 'd':
        case 'i': {
            int32_t value = (int32_t)psx_next(args);
            sign = value < 0 ? "-" : plus ? "+" : space ? " " : "";
            body = psx_digits(end, value < 0 ? 0u - (uint32_t)value : (uint32_t)value, 10, 0);
            break;
        }
        case 'u': body = psx_digits(end, psx_next(args), 10, 0); break;
        case 'o': body = psx_digits(end, psx_next(args), 8, 0); break;
        case 'x':
        case 'X':
        case 'p': {
            uint32_t value = psx_next(args);
            if ((alt && value != 0) || conversion == 'p') sign = "0x";
            body = psx_digits(end, value, 16, conversion == 'X');
            break;
        }
        case 'c':
            numeric = 0;
            buffer[0] = (char)psx_next(args);
            body = buffer;
            end = buffer + 1;
            break;
        case 's': {
            numeric = 0;
            uint32_t address = psx_next(args);
            body = address ? psx_guest(address) : "(null)";
            size_t len = 0;
            while (len < (1u << 16) && body[len]) len++;
            if (precise && precision < len) len = precision;
            end = (char *)(uintptr_t)(body + len);
            break;
        }
        case '%':
            numeric = 0;
            body = "%";
            end = (char *)(uintptr_t)(body + 1);
            break;
        default:
            numeric = 0;
            buffer[0] = '%';
            buffer[1] = conversion;
            body = buffer;
            end = buffer + 2;
            break;
        }
        size_t body_len = (size_t)(end - body);
        if (numeric && precise && precision > body_len) lead = precision - body_len;
        size_t sign_len = strlen(sign);
        size_t used = sign_len + lead + body_len;
        size_t pad = width > used ? width - used : 0;
        if (left) {
            psx_put(out, sign, sign_len);
            psx_repeat(out, '0', lead);
            psx_put(out, body, body_len);
            psx_repeat(out, ' ', pad);
        } else if (zero && numeric && !precise) {
            psx_put(out, sign, sign_len);
            psx_repeat(out, '0', pad);
            psx_put(out, body, body_len);
        } else {
            psx_repeat(out, ' ', pad);
            psx_put(out, sign, sign_len);
            psx_repeat(out, '0', lead);
            psx_put(out, body, body_len);
        }
    }
}

uint64_t ra_bios_printf(uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t sp) {
    struct psx_args args = {{(uint32_t)a1, (uint32_t)a2, (uint32_t)a3}, (uint32_t)sp, 0};
    struct psx_text out = {NULL, 0, 0};
    psx_format(&out, psx_guest(a0), &args);
    psx_tty(out.bytes, out.len);
    free(out.bytes);
    return out.len;
}

void ra_bios_std_out_putchar(uint64_t c) {
    char byte = (char)c;
    psx_tty(&byte, 1);
}

void ra_bios_std_out_puts(uint64_t text) {
    const char *s = psx_guest(text);
    psx_tty(s, strlen(s));
}

void ra_bios_exit(uint64_t code) {
    fflush(stdout);
    exit((int)(int32_t)code);
}

// Memory at `at`, or NULL when it cannot be had there.
static void *psx_map(uintptr_t at, size_t size) {
#ifdef _WIN32
    return VirtualAlloc((void *)at, size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
#else
    void *p = mmap((void *)at, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) return NULL;
    if (p != (void *)at) {
        munmap(p, size);
        return NULL;
    }
    return p;
#endif
}

// Maps the console's memory and loads the program's image (`image.bin`, the bytes the PS-X EXE
// loads into RAM at its address) where the program reads it; zero when either cannot be had.
static int ra_psx_start(const char *image_path) {
    for (size_t i = 0; i < sizeof psx_regions / sizeof psx_regions[0]; i++) {
        if (psx_map(psx_regions[i].at, psx_regions[i].size) != (void *)psx_regions[i].at) {
            fprintf(stderr, "ra: cannot map the console's memory at 0x%llx\n", (unsigned long long)psx_regions[i].at);
            return 0;
        }
    }
#ifdef _WIN32
    FILE *f = NULL;
    if (fopen_s(&f, image_path, "rb") != 0) f = NULL;
#else
    FILE *f = fopen(image_path, "rb");
#endif
    if (!f) {
        fprintf(stderr, "ra: cannot open %s\n", image_path);
        return 0;
    }
    size_t read = fread((void *)(uintptr_t)RA_IMAGE_BASE, 1, RA_IMAGE_SIZE, f);
    fclose(f);
    if (read == 0) {
        fprintf(stderr, "ra: %s is empty\n", image_path);
        return 0;
    }
    return 1;
}

#endif  // RA_PSX_RUNTIME
#endif  // RHIPPER_PSX_H
