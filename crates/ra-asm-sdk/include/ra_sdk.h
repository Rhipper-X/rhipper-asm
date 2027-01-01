/*
 * ra_sdk.h - the console SDK's core, for C.
 *
 * One set of functions for every console: memory, time, threads, files, a frame to draw into,
 * sound, controllers and a text log. A console's own SDK installs a table of functions at
 * start-up with ra_sdk_install; the ra_sdk_* functions below go through it.
 *
 * Every function returns a status: zero or more for success, one of the negative RA_SDK_*
 * errors otherwise. A console that lacks a capability returns RA_SDK_UNSUPPORTED from its
 * functions; ra_sdk_info says up front which capabilities are there. Results come back through
 * `out` pointers, which must not be null.
 *
 * Pixels and sound samples are in the machine's own byte order.
 *
 * This file is written by hand and matches crates/ra-asm-sdk/src/abi.rs and types.rs; the
 * crate's tests compare the two.
 */
#ifndef RA_SDK_H
#define RA_SDK_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(__cplusplus)
#define RA_SDK_STATIC_ASSERT(what) static_assert(what, #what)
#elif defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
#define RA_SDK_STATIC_ASSERT(what) _Static_assert(what, #what)
#else
#define RA_SDK_STATIC_ASSERT(what) struct ra_sdk_static_assert_unused
#endif

/* Errors. */

#define RA_SDK_OK 0
#define RA_SDK_UNSUPPORTED (-1)      /* the console does not have this capability */
#define RA_SDK_NOT_INSTALLED (-2)    /* no console is installed yet */
#define RA_SDK_INVALID_ARGUMENT (-3) /* out of range, null, or not text */
#define RA_SDK_NOT_FOUND (-4)        /* no such file, device, region or port */
#define RA_SDK_NOT_CONNECTED (-5)    /* the port is there and nothing is plugged in */
#define RA_SDK_BAD_HANDLE (-6)       /* not a handle the console gave out, or closed */
#define RA_SDK_BUSY (-7)             /* in use */
#define RA_SDK_NO_MEMORY (-8)        /* out of memory or of handles */
#define RA_SDK_NO_SPACE (-9)         /* the device is full */
#define RA_SDK_READ_ONLY (-10)       /* cannot be written */
#define RA_SDK_EXISTS (-11)          /* already there */
#define RA_SDK_TOO_LONG (-12)        /* a name does not fit its record */
#define RA_SDK_TIMED_OUT (-13)       /* the wait ended first */
#define RA_SDK_IO (-14)              /* the device failed */

/* The console. */

#define RA_SDK_CAP_MEMORY (1u << 0)      /* the memory map and the allocator's region */
#define RA_SDK_CAP_CLOCK (1u << 1)       /* the monotonic clock */
#define RA_SDK_CAP_SLEEP (1u << 2)       /* a sleep that gives the time away */
#define RA_SDK_CAP_THREADS (1u << 3)     /* threads, a mutex and an event */
#define RA_SDK_CAP_PREEMPTIVE (1u << 4)  /* a timer switches threads; clear, they yield */
#define RA_SDK_CAP_FILES (1u << 5)       /* files on at least one device */
#define RA_SDK_CAP_FRAME (1u << 6)       /* a frame to draw into */
#define RA_SDK_CAP_VBLANK (1u << 7)      /* the vertical blank is waited for and counted */
#define RA_SDK_CAP_PALETTE (1u << 8)     /* the frame can be indexed */
#define RA_SDK_CAP_SOUND (1u << 9)       /* the sound stream */
#define RA_SDK_CAP_INPUT (1u << 10)      /* controller ports */
#define RA_SDK_CAP_LOG (1u << 11)        /* the text log goes somewhere */
#define RA_SDK_CAP_BIG_ENDIAN (1u << 12) /* the machine is big-endian */
#define RA_SDK_CAP_KERNEL (1u << 13)     /* an operating system runs under the SDK */

typedef struct ra_sdk_info {
    char name[16];      /* the console's short name, padded with zero bytes */
    uint32_t caps;      /* RA_SDK_CAP_* */
    uint32_t cpus;      /* processors a program's threads run on */
    uint32_t pad_ports; /* controller ports */
    uint32_t reserved;
    uint64_t ram_bytes; /* the main memory */
} ra_sdk_info_t;
RA_SDK_STATIC_ASSERT(sizeof(ra_sdk_info_t) == 40);

/* Memory. */

typedef struct ra_sdk_region {
    uintptr_t base; /* the address of the first byte */
    size_t len;     /* the bytes in it */
} ra_sdk_region_t;

#define RA_SDK_MEMORY_MAIN 0u
#define RA_SDK_MEMORY_VIDEO 1u
#define RA_SDK_MEMORY_SOUND 2u
#define RA_SDK_MEMORY_ROM 3u
#define RA_SDK_MEMORY_EXPANSION 4u

typedef struct ra_sdk_memory_region {
    ra_sdk_region_t region;
    uint32_t kind; /* RA_SDK_MEMORY_* */
    uint32_t reserved;
} ra_sdk_memory_region_t;

/* Threads. */

typedef void (*ra_sdk_thread_entry_t)(uintptr_t arg);

#define RA_SDK_THREAD_MAIN 0u /* the thread the program started on */

#define RA_SDK_EVENT_MANUAL (1u << 0) /* stays set until reset; clear, one wait takes it */
#define RA_SDK_EVENT_SET (1u << 1)    /* starts set */

#define RA_SDK_FOREVER UINT64_MAX /* the timeout of a wait that never gives up */

/* Files. A path is "device:/directory/name". */

#define RA_SDK_DEVICE_DISC 0u /* the disc in the drive */
#define RA_SDK_DEVICE_CART 1u /* the cartridge's own file system */
#define RA_SDK_DEVICE_CARD 2u /* a memory card or a controller's pack */
#define RA_SDK_DEVICE_HOST 3u /* the development machine at the other end of a link */
#define RA_SDK_DEVICE_DISK 4u /* a disk of the console's own */

#define RA_SDK_DEVICE_PRESENT (1u << 0)   /* the medium is in */
#define RA_SDK_DEVICE_READ_ONLY (1u << 1) /* nothing on it can be written */
#define RA_SDK_DEVICE_REMOVABLE (1u << 2) /* the medium can be taken out */

typedef struct ra_sdk_device {
    char name[8];         /* the part of a path before ":/", padded with zero bytes */
    uint32_t kind;        /* RA_SDK_DEVICE_DISC and the rest */
    uint32_t flags;       /* RA_SDK_DEVICE_PRESENT and the rest */
    uint64_t total_bytes; /* zero when unknown */
    uint64_t free_bytes;  /* zero when unknown or read only */
} ra_sdk_device_t;
RA_SDK_STATIC_ASSERT(sizeof(ra_sdk_device_t) == 32);

#define RA_SDK_OPEN_READ (1u << 0)
#define RA_SDK_OPEN_WRITE (1u << 1)
#define RA_SDK_OPEN_CREATE (1u << 2)   /* made when it is not there */
#define RA_SDK_OPEN_TRUNCATE (1u << 3) /* emptied */
#define RA_SDK_OPEN_APPEND (1u << 4)   /* every write goes to the end */

#define RA_SDK_SEEK_START 0u
#define RA_SDK_SEEK_CURRENT 1u
#define RA_SDK_SEEK_END 2u

#define RA_SDK_NAME_MAX 128
#define RA_SDK_ENTRY_DIRECTORY (1u << 0)

typedef struct ra_sdk_dir_entry {
    char name[RA_SDK_NAME_MAX]; /* name_len bytes count; no zero byte is promised */
    uint32_t name_len;
    uint32_t flags; /* RA_SDK_ENTRY_DIRECTORY or zero */
    uint64_t size;  /* zero for a directory */
} ra_sdk_dir_entry_t;
RA_SDK_STATIC_ASSERT(sizeof(ra_sdk_dir_entry_t) == 144);

/* The frame. A pixel wider than a byte is one word in the machine's own byte order. */

#define RA_SDK_PIXEL_RGB565 0u
#define RA_SDK_PIXEL_RGBA5551 1u
#define RA_SDK_PIXEL_ARGB1555 2u
#define RA_SDK_PIXEL_RGBA8888 3u
#define RA_SDK_PIXEL_ARGB8888 4u
#define RA_SDK_PIXEL_INDEXED8 5u

typedef struct ra_sdk_frame_info {
    uint32_t width;
    uint32_t height;
    uint32_t stride;      /* bytes from one row's start to the next row's */
    uint32_t format;      /* RA_SDK_PIXEL_* */
    uint32_t refresh_mhz; /* frames a second, in thousandths */
    uint32_t reserved;
} ra_sdk_frame_info_t;
RA_SDK_STATIC_ASSERT(sizeof(ra_sdk_frame_info_t) == 24);

/* Called once by ra_sdk_frame_draw with the pixels of the frame that is not on screen. */
typedef void (*ra_sdk_draw_t)(uint8_t *pixels, size_t len, void *user);

/* Sound. Samples are signed 16-bit, the channels of one moment side by side. */

typedef struct ra_sdk_sound_format {
    uint32_t rate;     /* samples a second, for each channel */
    uint32_t channels; /* one or two */
    uint32_t capacity; /* samples the stream holds before a push comes back short */
    uint32_t reserved;
} ra_sdk_sound_format_t;
RA_SDK_STATIC_ASSERT(sizeof(ra_sdk_sound_format_t) == 16);

/* Controllers. */

#define RA_SDK_BUTTON_UP (1u << 0)
#define RA_SDK_BUTTON_DOWN (1u << 1)
#define RA_SDK_BUTTON_LEFT (1u << 2)
#define RA_SDK_BUTTON_RIGHT (1u << 3)
#define RA_SDK_BUTTON_SOUTH (1u << 4) /* the face buttons, by where they sit */
#define RA_SDK_BUTTON_EAST (1u << 5)
#define RA_SDK_BUTTON_WEST (1u << 6)
#define RA_SDK_BUTTON_NORTH (1u << 7)
#define RA_SDK_BUTTON_L1 (1u << 8)
#define RA_SDK_BUTTON_R1 (1u << 9)
#define RA_SDK_BUTTON_L2 (1u << 10)
#define RA_SDK_BUTTON_R2 (1u << 11)
#define RA_SDK_BUTTON_L3 (1u << 12)
#define RA_SDK_BUTTON_R3 (1u << 13)
#define RA_SDK_BUTTON_START (1u << 14)
#define RA_SDK_BUTTON_SELECT (1u << 15)
#define RA_SDK_BUTTON_AUX_UP (1u << 16) /* a second set of directions */
#define RA_SDK_BUTTON_AUX_DOWN (1u << 17)
#define RA_SDK_BUTTON_AUX_LEFT (1u << 18)
#define RA_SDK_BUTTON_AUX_RIGHT (1u << 19)
#define RA_SDK_BUTTON_UNDER (1u << 20) /* the trigger under the pad */

#define RA_SDK_AXIS_LEFT_STICK (1u << 0)
#define RA_SDK_AXIS_RIGHT_STICK (1u << 1)
#define RA_SDK_AXIS_TRIGGERS (1u << 2)

typedef struct ra_sdk_pad_info {
    uint32_t buttons; /* RA_SDK_BUTTON_* the pad can report */
    uint32_t axes;    /* RA_SDK_AXIS_* the pad can report */
} ra_sdk_pad_info_t;
RA_SDK_STATIC_ASSERT(sizeof(ra_sdk_pad_info_t) == 8);

typedef struct ra_sdk_pad_state {
    uint32_t buttons; /* RA_SDK_BUTTON_* held down */
    int16_t lx;       /* sticks: -32768 to 32767, right and down positive */
    int16_t ly;
    int16_t rx;
    int16_t ry;
    uint8_t lt; /* triggers: 0 to 255 */
    uint8_t rt;
    uint16_t reserved;
} ra_sdk_pad_state_t;
RA_SDK_STATIC_ASSERT(sizeof(ra_sdk_pad_state_t) == 16);

/* The log. */

#define RA_SDK_LOG_ERROR 0u
#define RA_SDK_LOG_WARN 1u
#define RA_SDK_LOG_INFO 2u
#define RA_SDK_LOG_DEBUG 3u

/*
 * The table a console installs. Every slot takes `ctx` first and returns a status. A slot left
 * null is a capability the console does not have. Text comes as a pointer and a length, with no
 * zero byte after it.
 */

#define RA_SDK_VERSION 1u

typedef struct ra_sdk_vtable {
    uint32_t size;    /* sizeof(ra_sdk_vtable_t) */
    uint32_t version; /* RA_SDK_VERSION */
    void *ctx;

    int32_t (*info)(void *ctx, ra_sdk_info_t *out);

    int32_t (*memory_region)(void *ctx, uint32_t index, ra_sdk_memory_region_t *out);
    int32_t (*heap)(void *ctx, ra_sdk_region_t *out);

    int32_t (*clock_us)(void *ctx, uint64_t *out);
    int32_t (*sleep_us)(void *ctx, uint64_t us);
    int32_t (*frame_count)(void *ctx, uint64_t *out);

    int32_t (*thread_spawn)(void *ctx, ra_sdk_thread_entry_t entry, uintptr_t arg, size_t stack,
                            uint32_t *out);
    int32_t (*thread_current)(void *ctx, uint32_t *out);
    int32_t (*thread_yield)(void *ctx);
    int32_t (*thread_join)(void *ctx, uint32_t thread);
    int32_t (*mutex_create)(void *ctx, uint32_t *out);
    int32_t (*mutex_lock)(void *ctx, uint32_t mutex);
    int32_t (*mutex_unlock)(void *ctx, uint32_t mutex);
    int32_t (*mutex_destroy)(void *ctx, uint32_t mutex);
    int32_t (*event_create)(void *ctx, uint32_t flags, uint32_t *out);
    int32_t (*event_set)(void *ctx, uint32_t event);
    int32_t (*event_reset)(void *ctx, uint32_t event);
    int32_t (*event_wait)(void *ctx, uint32_t event, uint64_t timeout_us);
    int32_t (*event_destroy)(void *ctx, uint32_t event);

    int32_t (*device)(void *ctx, uint32_t index, ra_sdk_device_t *out);
    int32_t (*file_open)(void *ctx, const uint8_t *path, size_t len, uint32_t mode,
                         uint32_t *out);
    int32_t (*file_read)(void *ctx, uint32_t file, uint8_t *buf, size_t len, size_t *out);
    int32_t (*file_write)(void *ctx, uint32_t file, const uint8_t *buf, size_t len, size_t *out);
    int32_t (*file_seek)(void *ctx, uint32_t file, int64_t offset, uint32_t whence,
                         uint64_t *out);
    int32_t (*file_size)(void *ctx, uint32_t file, uint64_t *out);
    int32_t (*file_close)(void *ctx, uint32_t file);
    int32_t (*file_remove)(void *ctx, const uint8_t *path, size_t len);
    int32_t (*dir_open)(void *ctx, const uint8_t *path, size_t len, uint32_t *out);
    int32_t (*dir_read)(void *ctx, uint32_t dir, ra_sdk_dir_entry_t *out);
    int32_t (*dir_close)(void *ctx, uint32_t dir);

    int32_t (*frame_info)(void *ctx, ra_sdk_frame_info_t *out);
    int32_t (*frame_set_mode)(void *ctx, uint32_t width, uint32_t height, uint32_t format,
                              ra_sdk_frame_info_t *out);
    int32_t (*frame_set_palette)(void *ctx, const uint32_t *colors, size_t count);
    int32_t (*frame_draw)(void *ctx, ra_sdk_draw_t draw, void *user);
    int32_t (*frame_present)(void *ctx);
    int32_t (*frame_wait_vblank)(void *ctx);

    int32_t (*sound_open)(void *ctx, uint32_t rate, uint32_t channels,
                          ra_sdk_sound_format_t *out);
    int32_t (*sound_push)(void *ctx, const int16_t *samples, size_t count, size_t *out);
    int32_t (*sound_queued)(void *ctx, size_t *out);
    int32_t (*sound_close)(void *ctx);

    int32_t (*pad_info)(void *ctx, uint32_t port, ra_sdk_pad_info_t *out);
    int32_t (*pad_read)(void *ctx, uint32_t port, ra_sdk_pad_state_t *out);

    int32_t (*log)(void *ctx, uint32_t level, const uint8_t *text, size_t len);
} ra_sdk_vtable_t;

/*
 * Installs a console's table, which must stay valid for the rest of the program. Null takes the
 * installed one away. RA_SDK_INVALID_ARGUMENT when the size or the version is not this header's.
 */
int32_t ra_sdk_install(const ra_sdk_vtable_t *vtable);

/* What the console is and which capabilities it has. */
int32_t ra_sdk_info(ra_sdk_info_t *out);

/* Memory. */

/* Region `index` of the memory map; RA_SDK_NOT_FOUND past the last. */
int32_t ra_sdk_memory_region(uint32_t index, ra_sdk_memory_region_t *out);
/* The memory to give to an allocator: the same region on every call, and the caller's. */
int32_t ra_sdk_heap(ra_sdk_region_t *out);

/* Time. */

/* Microseconds since the console started. It never goes back. */
int32_t ra_sdk_clock_us(uint64_t *out);
/* Gives up the processor for at least this long. */
int32_t ra_sdk_sleep_us(uint64_t us);
/* The vertical blanks since the console started: the frame's tick. */
int32_t ra_sdk_frame_count(uint64_t *out);

/* Threads. Without RA_SDK_CAP_PREEMPTIVE one runs until it yields, waits or ends. */

/* Starts a thread at entry(arg); a stack of zero asks for the console's usual size. */
int32_t ra_sdk_thread_spawn(ra_sdk_thread_entry_t entry, uintptr_t arg, size_t stack,
                            uint32_t *out);
int32_t ra_sdk_thread_current(uint32_t *out);
int32_t ra_sdk_thread_yield(void);
/* Waits for the thread to end and frees it. A thread is joined once. */
int32_t ra_sdk_thread_join(uint32_t thread);

/* A mutex is not recursive. */
int32_t ra_sdk_mutex_create(uint32_t *out);
int32_t ra_sdk_mutex_lock(uint32_t mutex);
int32_t ra_sdk_mutex_unlock(uint32_t mutex);
int32_t ra_sdk_mutex_destroy(uint32_t mutex);

/* Makes an event from RA_SDK_EVENT_* flags. */
int32_t ra_sdk_event_create(uint32_t flags, uint32_t *out);
int32_t ra_sdk_event_set(uint32_t event);
int32_t ra_sdk_event_reset(uint32_t event);
/* RA_SDK_TIMED_OUT when the event is not set in time; a timeout of zero only looks. */
int32_t ra_sdk_event_wait(uint32_t event, uint64_t timeout_us);
int32_t ra_sdk_event_destroy(uint32_t event);

/* Files. */

/* Device `index`; RA_SDK_NOT_FOUND past the last. */
int32_t ra_sdk_device(uint32_t index, ra_sdk_device_t *out);
/* Opens the file with RA_SDK_OPEN_* flags. */
int32_t ra_sdk_file_open(const char *path, uint32_t mode, uint32_t *out);
/* The bytes read go to `out`: zero at the end of the file. */
int32_t ra_sdk_file_read(uint32_t file, uint8_t *buf, size_t len, size_t *out);
int32_t ra_sdk_file_write(uint32_t file, const uint8_t *buf, size_t len, size_t *out);
/* Moves the position by RA_SDK_SEEK_*; the new position from the start goes to `out`. */
int32_t ra_sdk_file_seek(uint32_t file, int64_t offset, uint32_t whence, uint64_t *out);
int32_t ra_sdk_file_size(uint32_t file, uint64_t *out);
int32_t ra_sdk_file_close(uint32_t file);
int32_t ra_sdk_file_remove(const char *path);
int32_t ra_sdk_dir_open(const char *path, uint32_t *out);
/* Returns 1 with the next entry written, 0 after the last. */
int32_t ra_sdk_dir_read(uint32_t dir, ra_sdk_dir_entry_t *out);
int32_t ra_sdk_dir_close(uint32_t dir);

/* The frame. */

int32_t ra_sdk_frame_info(ra_sdk_frame_info_t *out);
/* Exactly this size and format, or RA_SDK_UNSUPPORTED. */
int32_t ra_sdk_frame_set_mode(uint32_t width, uint32_t height, uint32_t format,
                              ra_sdk_frame_info_t *out);
/* The palette of an indexed frame from entry zero up; a color is 0x00RRGGBB. */
int32_t ra_sdk_frame_set_palette(const uint32_t *colors, size_t count);
/*
 * Calls `draw` once with the stride * height bytes of the frame that is not on screen. The
 * pixels are the caller's only inside `draw`, which must not call the frame functions.
 */
int32_t ra_sdk_frame_draw(ra_sdk_draw_t draw, void *user);
/* Puts the drawn frame on screen. What the next draw finds in the pixels is not defined. */
int32_t ra_sdk_frame_present(void);
int32_t ra_sdk_frame_wait_vblank(void);

/* Sound. */

/* Opens the one stream. `out` gets the rate and channels the console will play. */
int32_t ra_sdk_sound_open(uint32_t rate, uint32_t channels, ra_sdk_sound_format_t *out);
/* Queues samples and never waits; the samples taken go to `out`. */
int32_t ra_sdk_sound_push(const int16_t *samples, size_t count, size_t *out);
/* The samples queued and not yet played. */
int32_t ra_sdk_sound_queued(size_t *out);
int32_t ra_sdk_sound_close(void);

/* Controllers. RA_SDK_NOT_FOUND for a port the console lacks, RA_SDK_NOT_CONNECTED for an
 * empty one. */

int32_t ra_sdk_pad_info(uint32_t port, ra_sdk_pad_info_t *out);
int32_t ra_sdk_pad_read(uint32_t port, ra_sdk_pad_state_t *out);

/* The log. */

/* Writes one line at an RA_SDK_LOG_* level. */
int32_t ra_sdk_log(uint32_t level, const char *text);

#ifdef __cplusplus
}
#endif

#endif /* RA_SDK_H */
