/* What the C of every ROM uses. `ras rebuild` reads these words itself; a host's compiler takes
 * them from here. */
#pragma once
#include <stdint.h>
#include <stdbool.h>

/* The console and the size of its ROM. */
#define ROM(console, size) extern const int rom_of_##console

/* The file's place in the ROM: where it is there, its size, the address it runs at. */
#define REGION(name, at, size, address, cpu) extern const int region_##name

/* The address of what follows, and the bytes it has there. A function may grow: then it goes to
 * room marked FREE in its region, and a jump to it stays here. Without AT it is new, and goes
 * there at once. */
#define AT(address, size)
#define FREE(name, fill) extern const int name

/* On at another function, and not back here. */
#if defined(__clang__) && (defined(__x86_64__) || defined(__aarch64__))
#define JUMP(function) do { __attribute__((musttail)) return function(); } while (0)
#else
#define JUMP(function) do { function(); return; } while (0)
#endif
#define NEXT(function) JUMP(function)

/* Jumps and calls to addresses that no function here has. */
void jump_to(uint32_t address);
#define JUMP_TO(address) do { jump_to(address); return; } while (0)
#define CALL_TO(address) jump_to(address)

/* The end of what is known to be code. */
#define UNKNOWN() ((void)0)

/* Which of several encodings of the same thing the ROM has: without one of these it is the
 * shortest. LONG is a jump or a call in a longer form than it needs. */
#define ALT(n)
#define LONG
#define LONG2
#define LONG3
#define LONG4
#define LONG5

/* Bytes that are written as they are. */
#define RAW(...) ((void)0)
