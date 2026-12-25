/* The words the C of a PlayStation BIOS is written in. */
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

#define RA_UNUSED __attribute__((unused))
#define RA_ALIGNED(n) __attribute__((aligned(n)))
#define trap() __builtin_trap()
#define RA_UNREACHABLE() __builtin_trap()

/* A round of a loop that only takes its time, as long as the console's own. */
#define WAIT() __asm__ volatile("nop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop")

/* The arguments past `last`, one after the other. */
#define MORE(last) ({ __builtin_va_list more; __builtin_va_start(more, last); *(u32 *)&more; })

/* The registers of coprocessor 0, and those of the geometry coprocessor with its commands. */
#define MFC0(n) ({ u32 got; __asm__ volatile("mfc0 %0,$%1\n\tnop" : "=r"(got) : "i"(n)); got; })
#define MTC0(n, value) __asm__ volatile("mtc0 %z0,$%1\n\tnop\n\tnop" : : "dJ"((u32)(value)), "i"(n) : "memory")
#define MFC2(n) ({ u32 got; __asm__ volatile("mfc2 %0,$%1\n\tnop" : "=r"(got) : "i"(n)); got; })
#define MTC2(n, value) __asm__ volatile("mtc2 %z0,$%1\n\tnop\n\tnop" : : "dJ"((u32)(value)), "i"(n))
#define CFC2(n) ({ u32 got; __asm__ volatile("cfc2 %0,$%1\n\tnop" : "=r"(got) : "i"(n)); got; })
#define CTC2(n, value) __asm__ volatile("ctc2 %z0,$%1\n\tnop\n\tnop" : : "dJ"((u32)(value)), "i"(n))
#define GTE(command) __asm__ volatile("cop2 %0\n\tnop" : : "i"(command))

/* The leading zeros of a number that is not negative. */
#define CLZ(x) ({ MTC2(30, x); MFC2(31); })

/* A system call: the exception handler gives back every register but the result. */
static inline __attribute__((always_inline)) u32 SYSCALL(u32 number, u32 of)
{
    register u32 a0 __asm__("$4") = number;
    register u32 a1 __asm__("$5") = of;
    register u32 v0 __asm__("$2");
    __asm__ volatile("syscall" : "=r"(v0) : "r"(a0), "r"(a1) : "memory");
    return v0;
}

/* prototypes */
