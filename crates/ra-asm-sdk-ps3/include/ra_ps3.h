/* The PlayStation 3's SDK for C: the kernel's calls this project's SDK has a function for.
 *
 * Each function is the call itself: its number and `sc`. What it gives is zero when done, or
 * one of the errors below. Where the kernel writes something back, the argument's type says
 * how wide: a thread's id and a count of bytes read or written are 64 bits, a mutex's id, a
 * file's number and an address are 32.
 *
 * A program starts at `_start` of the SDK's start code, which calls
 *
 *     int main(int argc, char **argv, char **envp);
 *
 * and ends the process with what it gives. A program built with this is plain and unsigned: a
 * retail console does not start it.
 */
#ifndef RA_PS3_H
#define RA_PS3_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RA_PS3_EAGAIN 0x80010001u
#define RA_PS3_EINVAL 0x80010002u
#define RA_PS3_ENOSYS 0x80010003u
#define RA_PS3_ENOMEM 0x80010004u
#define RA_PS3_ESRCH 0x80010005u
#define RA_PS3_ENOENT 0x80010006u
#define RA_PS3_EDEADLK 0x80010008u
#define RA_PS3_EPERM 0x80010009u
#define RA_PS3_EBUSY 0x8001000au
#define RA_PS3_ETIMEDOUT 0x8001000bu
#define RA_PS3_EFAULT 0x8001000du
#define RA_PS3_EALIGN 0x80010010u
#define RA_PS3_EISDIR 0x80010012u
#define RA_PS3_EEXIST 0x80010014u
#define RA_PS3_EROFS 0x80010026u
#define RA_PS3_EACCES 0x80010029u
#define RA_PS3_EBADF 0x8001002au
#define RA_PS3_EIO 0x8001002bu
#define RA_PS3_EMFILE 0x8001002cu

/* What `sys_ppu_thread_create` is given for a thread's function: the address of the function's
 * descriptor, and what the thread finds in r13. */
typedef struct ra_ps3_thread_entry {
    uint32_t function;
    uint32_t thread_data;
} ra_ps3_thread_entry;

/* What `sys_prx_start_module` is given: the size of this, a command, and an address. By command 1
 * the kernel writes the address of the descriptor of the module's start, all ones when it has
 * none; the program calls that and says by command 2 that it did. */
typedef struct ra_ps3_module_start {
    uint64_t size;
    uint64_t command;
    uint64_t start;
} ra_ps3_module_start;

/* The process. */
int sys_process_getpid(void);
int sys_process_exit(int code);

/* Threads. A thread's function ends the thread itself, with `sys_ppu_thread_exit`. */
int sys_ppu_thread_exit(uint64_t value);
int sys_ppu_thread_yield(void);
int sys_ppu_thread_join(uint32_t thread, uint64_t *value);
int sys_ppu_thread_detach(uint32_t thread);
int sys_ppu_thread_set_priority(uint32_t thread, int priority);
int sys_ppu_thread_get_priority(uint32_t thread, int32_t *priority);
int sys_ppu_thread_create(uint64_t *thread, const ra_ps3_thread_entry *entry, uint64_t argument, uint64_t unused, int priority, uint32_t stack, uint64_t flags, const char *name);
int sys_ppu_thread_start(uint32_t thread);

/* Mutexes. The first word of the attributes is the order those that wait get it in. */
int sys_mutex_create(uint32_t *mutex, const void *attributes);
int sys_mutex_destroy(uint32_t mutex);
int sys_mutex_lock(uint32_t mutex, uint64_t timeout);
int sys_mutex_trylock(uint32_t mutex);
int sys_mutex_unlock(uint32_t mutex);

/* Time. */
int sys_timer_usleep(uint64_t microseconds);
int sys_timer_sleep(uint32_t seconds);
int sys_time_get_current_time(uint64_t *seconds, uint64_t *nanoseconds);
uint64_t sys_time_get_timebase_frequency(void);

/* Memory, in pages of a megabyte (flags 0x400) or of 64 kilobytes (0x200). */
int sys_memory_allocate(uint32_t size, uint64_t flags, uint32_t *address);
int sys_memory_free(uint32_t address);

/* The terminal. */
int sys_tty_write(uint32_t channel, const void *text, uint32_t size, uint32_t *written);

/* Modules. What the first gives is the module's id, or an error. */
int sys_prx_load_module(const char *path, uint64_t flags, const void *options);
int sys_prx_start_module(uint32_t module, uint64_t flags, ra_ps3_module_start *options);

/* Files. */
int sys_fs_open(const char *path, int flags, uint32_t *file, uint32_t mode, const void *argument, uint64_t size);
int sys_fs_read(uint32_t file, void *buffer, uint64_t size, uint64_t *read);
int sys_fs_write(uint32_t file, const void *buffer, uint64_t size, uint64_t *written);
int sys_fs_close(uint32_t file);

#ifdef __cplusplus
}
#endif

#endif
