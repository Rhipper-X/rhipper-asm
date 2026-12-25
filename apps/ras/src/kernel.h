// What kernel.c is written in: the processor's registers, its accesses to the console's memory,
// and the structures the kernel keeps there.
#ifndef RA_KERNEL_H
#define RA_KERNEL_H

#include <stdint.h>

// The registers, each a word the processor's 32 bits are the low half of, extended by its sign.
// `gp` is in `ra_gp`.
struct cpu {
    uint64_t zero, at, v0, v1, a0, a1, a2, a3;
    uint64_t t0, t1, t2, t3, t4, t5, t6, t7;
    uint64_t s0, s1, s2, s3, s4, s5, s6, s7;
    uint64_t t8, t9, k0, k1, gp, sp, fp, ra;
    uint64_t hi, lo;
};
extern uint64_t ra_gp;

// Coprocessor 0, by register number.
extern struct cop0 {
    uint64_t r0[3], bpc, r4, bda, tar, dcic, badvaddr, bdam, r10, bpcm, status, cause, epc, prid;
} cop0 __asm__("ra_cop0");

// The console's memory: a word, a half and a byte, each load of a half or a byte without its sign.
#define ACCESS static inline __attribute__((always_inline, nodebug))
// What the rest of the port calls a function of the kernel by; a debugger steps through it.
#define ENTRY __attribute__((nodebug))
uint32_t ra_ld32(uint64_t address);
uint16_t ra_ld16(uint64_t address);
uint8_t ra_ld8(uint64_t address);
void ra_st32(uint64_t address, uint32_t value);
void ra_st16(uint64_t address, uint16_t value);
void ra_st8(uint64_t address, uint8_t value);
ACCESS uint32_t lw(uint32_t address) { return ra_ld32(address); }
ACCESS uint16_t lhu(uint32_t address) { return ra_ld16(address); }
ACCESS uint8_t lbu(uint32_t address) { return ra_ld8(address); }
ACCESS void sw(uint32_t address, uint32_t value) { ra_st32(address, value); }
ACCESS void sh(uint32_t address, uint16_t value) { ra_st16(address, value); }
ACCESS void sb(uint32_t address, uint8_t value) { ra_st8(address, value); }

// Where a block of the kernel starts: its address, and the instructions it is. The console's time
// goes on by them, and an interrupt that waits is taken here.
#define AT(address, instructions) ra_tick(cpu, address, instructions)
void ra_tick(struct cpu *cpu, uint64_t address, uint64_t instructions);
void ra_step(uint64_t instructions);

// A call of the function at an address, and a jump there that does not come back.
void ra_call(struct cpu *cpu, uint64_t target);
void ra_psx_jump(struct cpu *cpu, uint64_t target);
// The processor's exception `code` (8 is `syscall`) at the instruction at `address`.
void ra_psx_exception(struct cpu *cpu, uint64_t code, uint64_t address);
// `jr` with `rfe` in its delay slot, the way out of the exception handler; `function` is the one
// that jumps.
void ra_psx_return(struct cpu *cpu, uint64_t target, uint64_t function);
// The status register was written: an interrupt may be on now.
void ra_psx_status(void);
void ra_trap(uint64_t address, uint64_t code);
#define RA_NORETURN _Noreturn
#define RA_U32(address) (*(uint32_t *)(address))

// The geometry coprocessor: its 32 data registers and its 32 of control, and its commands.
extern uint32_t ra_gte[64];
void ra_gte_rtps(void *gte, uint64_t command);
void ra_gte_rtpt(void *gte, uint64_t command);
void ra_gte_nclip(void *gte, uint64_t command);
void ra_gte_ncds(void *gte, uint64_t command);
void ra_gte_avsz3(void *gte, uint64_t command);
void ra_gte_avsz4(void *gte, uint64_t command);
void ra_gte_mvmva(void *gte, uint64_t command);

#ifndef RA_UNREACHABLE
#define RA_UNREACHABLE() __builtin_unreachable()
#endif

// The table of tables: where each of the kernel's tables is, and in the word after that how many
// bytes it takes.
enum {
    CHAINS = 0x100,       // struct chain[4]
    PROCESS = 0x108,      // the address of the running thread, a word
    THREADS = 0x110,      // struct thread[]
    THREADS_SIZE = 0x114,
    EVENTS = 0x120,       // struct event[]
    EVENTS_SIZE = 0x124,
    FILES = 0x140,        // 16 of 0x2c bytes
    DEVICES = 0x150,      // 10 of 0x50 bytes
};

// The handlers of an exception, four lists by priority. The exception handler calls `first` of
// each handler, and `second` with its answer when that is not zero.
struct chain {
    uint32_t handlers, unused;
};
struct handler {
    uint32_t next, second, first, unused;
};

// A thread: the registers of the program it runs, as the last exception left them.
struct thread {
    uint32_t status;      // 0x00: 0x1000 free, 0x4000 used
    uint32_t unused;      // 0x04
    uint32_t r[32];       // 0x08
    uint32_t epc;         // 0x88
    uint32_t hi, lo;      // 0x8c, 0x90
    uint32_t sr;          // 0x94
    uint32_t cause;       // 0x98
    uint32_t rest[9];
};

struct event {
    uint32_t class_;      // 0x00
    uint32_t status;      // 0x04: 0 free, 0x1000 disabled, 0x2000 enabled, 0x4000 ready
    uint32_t spec;        // 0x08
    uint32_t mode;        // 0x0c: 0x1000 calls `function`, 0x2000 marks the event ready
    uint32_t function;    // 0x10
    uint32_t unused[2];
};

// For a debugger: the kernel's structures as they are now (`p *running()`, `p events()[3]`).
void *ram(uint32_t address);
struct thread *running(void);
struct thread *threads(void);
struct event *events(void);
struct handler *handlers(unsigned priority);
struct cop0 *system_registers(void);

#ifdef RA_KERNEL_DEBUG
extern uint64_t ra_host[];
void *ram(uint32_t address) {
    return address ? (void *)(uintptr_t)(ra_host[9] + (address & 0x1fffff)) : 0;
}
static uint32_t word(uint32_t address) { return *(uint32_t *)ram(address); }
struct cop0 *system_registers(void) { return &cop0; }
struct thread *running(void) { return ram(word(word(PROCESS))); }
struct thread *threads(void) { return ram(word(THREADS)); }
struct event *events(void) { return ram(word(EVENTS)); }
struct handler *handlers(unsigned priority) { return ram(word(word(CHAINS) + 8 * priority)); }
#endif

#endif
