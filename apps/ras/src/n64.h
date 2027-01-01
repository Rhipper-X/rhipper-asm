/* The words the C of a Nintendo 64 program is written in. */
#pragma once

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef signed char s8;
typedef short s16;
typedef int s32;
typedef long long s64;

/* What is at an address: memory, or a register of a device. */
#define U8(at) (*(volatile u8 *)(at))
#define U16(at) (*(volatile u16 *)(at))
#define U32(at) (*(volatile u32 *)(at))
#define U64(at) (*(volatile u64 *)(at))

#define RA_UNUSED __attribute__((unused))
#define RA_ALIGNED(n) __attribute__((aligned(n)))
#define trap() __builtin_trap()
#define RA_UNREACHABLE() __builtin_trap()

/* A round of a loop that only takes its time, as long as the console's own. */
#define WAIT() __asm__ volatile("nop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop")

/* Where the program's small data is: the register `gp` has this address for good. */
extern u8 ra_gp;

/* The registers of coprocessor 0. */
#define MFC0(n) ({ u32 got; __asm__ volatile("mfc0 %0,$%1" : "=r"(got) : "i"(n)); got; })
#define MTC0(n, value) __asm__ volatile("mtc0 %z0,$%1" : : "dJ"((u32)(value)), "i"(n) : "memory")

/* prototypes */
