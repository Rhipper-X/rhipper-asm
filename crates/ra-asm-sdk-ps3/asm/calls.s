# The kernel's calls, a function each: the call's number in r11, the arguments where the caller
# put them (r3 to r10), and what the kernel gives in r3. Each has a descriptor, so that C calls
# it as any function.

        .section .opd
        .global sys_process_getpid, sys_process_exit
        .global sys_ppu_thread_exit, sys_ppu_thread_yield, sys_ppu_thread_join, sys_ppu_thread_detach
        .global sys_ppu_thread_set_priority, sys_ppu_thread_get_priority, sys_ppu_thread_create, sys_ppu_thread_start
        .global sys_mutex_create, sys_mutex_destroy, sys_mutex_lock, sys_mutex_trylock, sys_mutex_unlock
        .global sys_timer_usleep, sys_timer_sleep, sys_time_get_current_time, sys_time_get_timebase_frequency
        .global sys_memory_allocate, sys_memory_free
        .global sys_tty_write
        .global sys_prx_load_module, sys_prx_start_module
        .global sys_fs_open, sys_fs_read, sys_fs_write, sys_fs_close
sys_process_getpid:              .quad .sys_process_getpid, .TOC.@tocbase, 0
sys_process_exit:                .quad .sys_process_exit, .TOC.@tocbase, 0
sys_ppu_thread_exit:             .quad .sys_ppu_thread_exit, .TOC.@tocbase, 0
sys_ppu_thread_yield:            .quad .sys_ppu_thread_yield, .TOC.@tocbase, 0
sys_ppu_thread_join:             .quad .sys_ppu_thread_join, .TOC.@tocbase, 0
sys_ppu_thread_detach:           .quad .sys_ppu_thread_detach, .TOC.@tocbase, 0
sys_ppu_thread_set_priority:     .quad .sys_ppu_thread_set_priority, .TOC.@tocbase, 0
sys_ppu_thread_get_priority:     .quad .sys_ppu_thread_get_priority, .TOC.@tocbase, 0
sys_ppu_thread_create:           .quad .sys_ppu_thread_create, .TOC.@tocbase, 0
sys_ppu_thread_start:            .quad .sys_ppu_thread_start, .TOC.@tocbase, 0
sys_mutex_create:                .quad .sys_mutex_create, .TOC.@tocbase, 0
sys_mutex_destroy:               .quad .sys_mutex_destroy, .TOC.@tocbase, 0
sys_mutex_lock:                  .quad .sys_mutex_lock, .TOC.@tocbase, 0
sys_mutex_trylock:               .quad .sys_mutex_trylock, .TOC.@tocbase, 0
sys_mutex_unlock:                .quad .sys_mutex_unlock, .TOC.@tocbase, 0
sys_timer_usleep:                .quad .sys_timer_usleep, .TOC.@tocbase, 0
sys_timer_sleep:                 .quad .sys_timer_sleep, .TOC.@tocbase, 0
sys_time_get_current_time:       .quad .sys_time_get_current_time, .TOC.@tocbase, 0
sys_time_get_timebase_frequency: .quad .sys_time_get_timebase_frequency, .TOC.@tocbase, 0
sys_memory_allocate:             .quad .sys_memory_allocate, .TOC.@tocbase, 0
sys_memory_free:                 .quad .sys_memory_free, .TOC.@tocbase, 0
sys_tty_write:                   .quad .sys_tty_write, .TOC.@tocbase, 0
sys_prx_load_module:             .quad .sys_prx_load_module, .TOC.@tocbase, 0
sys_prx_start_module:            .quad .sys_prx_start_module, .TOC.@tocbase, 0
sys_fs_open:                     .quad .sys_fs_open, .TOC.@tocbase, 0
sys_fs_read:                     .quad .sys_fs_read, .TOC.@tocbase, 0
sys_fs_write:                    .quad .sys_fs_write, .TOC.@tocbase, 0
sys_fs_close:                    .quad .sys_fs_close, .TOC.@tocbase, 0

        .text
.sys_process_getpid:
        li      11, 1
        sc
        blr
.sys_process_exit:
        li      11, 22
        sc
        blr
.sys_ppu_thread_exit:
        li      11, 41
        sc
        blr
.sys_ppu_thread_yield:
        li      11, 43
        sc
        blr
.sys_ppu_thread_join:
        li      11, 44
        sc
        blr
.sys_ppu_thread_detach:
        li      11, 45
        sc
        blr
.sys_ppu_thread_set_priority:
        li      11, 47
        sc
        blr
.sys_ppu_thread_get_priority:
        li      11, 48
        sc
        blr
.sys_ppu_thread_create:
        li      11, 52
        sc
        blr
.sys_ppu_thread_start:
        li      11, 53
        sc
        blr
.sys_mutex_create:
        li      11, 100
        sc
        blr
.sys_mutex_destroy:
        li      11, 101
        sc
        blr
.sys_mutex_lock:
        li      11, 102
        sc
        blr
.sys_mutex_trylock:
        li      11, 103
        sc
        blr
.sys_mutex_unlock:
        li      11, 104
        sc
        blr
.sys_timer_usleep:
        li      11, 141
        sc
        blr
.sys_timer_sleep:
        li      11, 142
        sc
        blr
.sys_time_get_current_time:
        li      11, 145
        sc
        blr
.sys_time_get_timebase_frequency:
        li      11, 147
        sc
        blr
.sys_memory_allocate:
        li      11, 348
        sc
        blr
.sys_memory_free:
        li      11, 349
        sc
        blr
.sys_tty_write:
        li      11, 403
        sc
        blr
.sys_prx_load_module:
        li      11, 480
        sc
        blr
.sys_prx_start_module:
        li      11, 481
        sc
        blr
.sys_fs_open:
        li      11, 801
        sc
        blr
.sys_fs_read:
        li      11, 802
        sc
        blr
.sys_fs_write:
        li      11, 803
        sc
        blr
.sys_fs_close:
        li      11, 804
        sc
        blr
