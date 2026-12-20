//! Process management syscalls
use alloc::sync::Arc;

use crate::{
    config::PAGE_SIZE,
    fs::{open_file, OpenFlags},
    mm::{
        translated_refmut, translated_str, MapPermission, PageTable, PTEFlags, VirtAddr,
    },
    task::{
        add_task, current_task, current_user_token, exit_current_and_run_next,
        suspend_current_and_run_next,
    },
    timer::get_time_us,
};

#[repr(C)]
#[derive(Debug)]
pub struct TimeVal {
    pub sec: usize,
    pub usec: usize,
}

/// Highest invalid address boundary of the Sv39 lower (user) half.
const USER_VA_LIMIT: usize = 1 << 38;

/// Copy `data` into a user-accessible, writable virtual range.
///
/// Every page touched by the range is checked before any byte is written, so a
/// failure is atomic. The range may span multiple pages.
fn write_user_bytes(token: usize, dst: usize, data: &[u8]) -> bool {
    let Some(end) = dst.checked_add(data.len()) else {
        return false;
    };
    if end > USER_VA_LIMIT {
        return false;
    }
    let page_table = PageTable::from_token(token);

    // Validate every page before writing so a failure leaves user memory intact.
    let mut checked = 0;
    while checked < data.len() {
        let addr = dst + checked;
        let Some(pte) = page_table.translate(VirtAddr::from(addr).floor()) else {
            return false;
        };
        let flags = pte.flags();
        if !pte.is_valid()
            || (flags & (PTEFlags::W | PTEFlags::U)) != (PTEFlags::W | PTEFlags::U)
        {
            return false;
        }
        let offset = addr & (PAGE_SIZE - 1);
        checked += core::cmp::min(PAGE_SIZE - offset, data.len() - checked);
    }

    let mut written = 0;
    while written < data.len() {
        let addr = dst + written;
        let pte = page_table
            .translate(VirtAddr::from(addr).floor())
            .expect("validated user page disappeared");
        let offset = addr & (PAGE_SIZE - 1);
        let len = core::cmp::min(PAGE_SIZE - offset, data.len() - written);
        pte.ppn().get_bytes_array()[offset..offset + len]
            .copy_from_slice(&data[written..written + len]);
        written += len;
    }
    true
}

/// task exits and submit an exit code
pub fn sys_exit(exit_code: i32) -> ! {
    trace!("kernel:pid[{}] sys_exit", current_task().unwrap().pid.0);
    exit_current_and_run_next(exit_code);
    panic!("Unreachable in sys_exit!");
}

/// current task gives up resources for other tasks
pub fn sys_yield() -> isize {
    trace!("kernel:pid[{}] sys_yield", current_task().unwrap().pid.0);
    suspend_current_and_run_next();
    0
}

pub fn sys_getpid() -> isize {
    trace!("kernel: sys_getpid pid:{}", current_task().unwrap().pid.0);
    current_task().unwrap().pid.0 as isize
}

pub fn sys_fork() -> isize {
    trace!("kernel:pid[{}] sys_fork", current_task().unwrap().pid.0);
    let current_task = current_task().unwrap();
    let new_task = current_task.fork();
    let new_pid = new_task.pid.0;
    // modify trap context of new_task, because it returns immediately after switching
    let trap_cx = new_task.inner_exclusive_access().get_trap_cx();
    // we do not have to move to next instruction since we have done it before
    // for child process, fork returns 0
    trap_cx.x[10] = 0;
    // add new task to scheduler
    add_task(new_task);
    new_pid as isize
}

pub fn sys_exec(path: *const u8) -> isize {
    trace!("kernel:pid[{}] sys_exec", current_task().unwrap().pid.0);
    let token = current_user_token();
    let path = translated_str(token, path);
    if let Some(app_inode) = open_file(path.as_str(), OpenFlags::RDONLY) {
        let all_data = app_inode.read_all();
        let task = current_task().unwrap();
        task.exec(all_data.as_slice());
        0
    } else {
        -1
    }
}

/// If there is not a child process whose pid is same as given, return -1.
/// Else if there is a child process but it is still running, return -2.
pub fn sys_waitpid(pid: isize, exit_code_ptr: *mut i32) -> isize {
    trace!("kernel::pid[{}] sys_waitpid [{}]", current_task().unwrap().pid.0, pid);
    let task = current_task().unwrap();
    // find a child process

    // ---- access current PCB exclusively
    let mut inner = task.inner_exclusive_access();
    if !inner
        .children
        .iter()
        .any(|p| pid == -1 || pid as usize == p.getpid())
    {
        return -1;
        // ---- release current PCB
    }
    let pair = inner.children.iter().enumerate().find(|(_, p)| {
        // ++++ temporarily access child PCB exclusively
        p.inner_exclusive_access().is_zombie() && (pid == -1 || pid as usize == p.getpid())
        // ++++ release child PCB
    });
    if let Some((idx, _)) = pair {
        let child = inner.children.remove(idx);
        // confirm that child will be deallocated after being removed from children list
        assert_eq!(Arc::strong_count(&child), 1);
        let found_pid = child.getpid();
        // ++++ temporarily access child PCB exclusively
        let exit_code = child.inner_exclusive_access().exit_code;
        // ++++ release child PCB
        *translated_refmut(inner.memory_set.token(), exit_code_ptr) = exit_code;
        found_pid as isize
    } else {
        -2
    }
    // ---- release current PCB automatically
}

/// Get the current time and write `TimeVal` into the user address space.
///
/// The destination is resolved through the current process page table for each
/// page, so a `TimeVal` crossing a page boundary is handled as well.
pub fn sys_get_time(ts: *mut TimeVal, _tz: usize) -> isize {
    trace!("kernel:pid[{}] sys_get_time", current_task().unwrap().pid.0);
    let us = get_time_us();
    let tv = TimeVal {
        sec: us / 1_000_000,
        usec: us % 1_000_000,
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&tv as *const TimeVal).cast::<u8>(),
            core::mem::size_of::<TimeVal>(),
        )
    };
    if write_user_bytes(current_user_token(), ts as usize, bytes) {
        0
    } else {
        -1
    }
}

/// Map zero-filled anonymous memory at `[start, start + len)`.
pub fn sys_mmap(start: usize, len: usize, prot: usize) -> isize {
    trace!("kernel:pid[{}] sys_mmap", current_task().unwrap().pid.0);
    if start % PAGE_SIZE != 0 || prot == 0 || (prot & !0x7) != 0 {
        return -1;
    }
    let Some(end) = start.checked_add(len) else {
        return -1;
    };
    if end > USER_VA_LIMIT {
        return -1;
    }
    let Some(permission) = MapPermission::from_bits(((prot & 0x7) as u8) << 1) else {
        return -1;
    };
    let task = current_task().unwrap();
    let mapped = task.inner_exclusive_access().memory_set.mmap(
        VirtAddr::from(start),
        VirtAddr::from(end),
        permission | MapPermission::U,
    );
    if mapped {
        0
    } else {
        -1
    }
}

/// Remove the mappings covering `[start, start + len)`.
pub fn sys_munmap(start: usize, len: usize) -> isize {
    trace!("kernel:pid[{}] sys_munmap", current_task().unwrap().pid.0);
    if start % PAGE_SIZE != 0 {
        return -1;
    }
    let Some(end) = start.checked_add(len) else {
        return -1;
    };
    if end > USER_VA_LIMIT {
        return -1;
    }
    let task = current_task().unwrap();
    let unmapped = task
        .inner_exclusive_access()
        .memory_set
        .munmap(VirtAddr::from(start), VirtAddr::from(end));
    if unmapped {
        0
    } else {
        -1
    }
}

/// change data segment size
pub fn sys_sbrk(size: i32) -> isize {
    trace!("kernel:pid[{}] sys_sbrk", current_task().unwrap().pid.0);
    if let Some(old_brk) = current_task().unwrap().change_program_brk(size) {
        old_brk as isize
    } else {
        -1
    }
}

/// Create a child process which executes the named program in a fresh space.
pub fn sys_spawn(path: *const u8) -> isize {
    trace!("kernel:pid[{}] sys_spawn", current_task().unwrap().pid.0);
    let token = current_user_token();
    let path = translated_str(token, path);
    if let Some(app_inode) = open_file(path.as_str(), OpenFlags::RDONLY) {
        let all_data = app_inode.read_all();
        let parent = current_task().unwrap();
        let child = parent.spawn(all_data.as_slice());
        let pid = child.getpid();
        add_task(child);
        pid as isize
    } else {
        -1
    }
}

/// Set the current process scheduling priority (must be at least 2).
pub fn sys_set_priority(prio: isize) -> isize {
    trace!(
        "kernel:pid[{}] sys_set_priority",
        current_task().unwrap().pid.0
    );
    if prio < 2 {
        return -1;
    }
    let task = current_task().unwrap();
    task.inner_exclusive_access().priority = prio;
    prio
}
