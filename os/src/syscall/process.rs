//! Process management syscalls
use crate::config::PAGE_SIZE;
use crate::mm::{MapPermission, PageTable, PageTableEntry, PTEFlags, VirtAddr};
use crate::task::{
    change_program_brk, current_syscall_count, current_user_token, exit_current_and_run_next,
    mmap_current, munmap_current, suspend_current_and_run_next,
};
use crate::timer::get_time_us;

/// Highest invalid address boundary of the Sv39 lower (user) half.
const USER_VA_LIMIT: usize = 1 << 38;

/// Look up a valid leaf PTE in the current task's page table.
fn user_pte(token: usize, addr: usize) -> Option<PageTableEntry> {
    if addr >= USER_VA_LIMIT {
        return None;
    }
    let page_table = PageTable::from_token(token);
    let pte = page_table.translate(VirtAddr::from(addr).floor())?;
    if !pte.is_valid() {
        return None;
    }
    Some(pte)
}

/// Read one byte from a user-accessible, readable page.
fn read_user_byte(token: usize, addr: usize) -> Option<u8> {
    let pte = user_pte(token, addr)?;
    let flags = pte.flags();
    if (flags & (PTEFlags::R | PTEFlags::U)) != (PTEFlags::R | PTEFlags::U) {
        return None;
    }
    Some(pte.ppn().get_bytes_array()[addr & (PAGE_SIZE - 1)])
}

/// Copy `data` into a user-accessible, writable virtual range.
///
/// The range may span multiple pages; every touched page is validated before
/// any of its bytes are written.
fn write_user_bytes(token: usize, dst: usize, data: &[u8]) -> bool {
    let Some(end) = dst.checked_add(data.len()) else {
        return false;
    };
    if end > USER_VA_LIMIT {
        return false;
    }
    let page_table = PageTable::from_token(token);

    // Validate every page before writing any byte so a failure is atomic.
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

#[repr(C)]
#[derive(Debug)]
pub struct TimeVal {
    pub sec: usize,
    pub usec: usize,
}

/// task exits and submit an exit code
pub fn sys_exit(_exit_code: i32) -> ! {
    trace!("kernel: sys_exit");
    exit_current_and_run_next();
    panic!("Unreachable in sys_exit!");
}

/// current task gives up resources for other tasks
pub fn sys_yield() -> isize {
    trace!("kernel: sys_yield");
    suspend_current_and_run_next();
    0
}

/// Get the current time and write `TimeVal` into the user address space.
///
/// The destination is resolved through the current task's page table for each
/// page, so a `TimeVal` crossing a page boundary is handled as well.
pub fn sys_get_time(ts: *mut TimeVal, _tz: usize) -> isize {
    trace!("kernel: sys_get_time");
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

/// Inspect or modify one byte of the current task, or query its syscall counts.
///
/// Requests 0/1 validate the user page-table mapping and its permissions.
pub fn sys_trace(trace_request: usize, id: usize, data: usize) -> isize {
    trace!("kernel: sys_trace");
    let token = current_user_token();
    match trace_request {
        0 => match read_user_byte(token, id) {
            Some(value) => value as isize,
            None => -1,
        },
        1 => {
            let byte = [data as u8];
            if write_user_bytes(token, id, &byte) {
                0
            } else {
                -1
            }
        }
        2 => current_syscall_count(id) as isize,
        _ => -1,
    }
}

/// Map zero-filled anonymous memory at `[start, start + len)`.
pub fn sys_mmap(start: usize, len: usize, prot: usize) -> isize {
    trace!("kernel: sys_mmap");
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
    if mmap_current(
        VirtAddr::from(start),
        VirtAddr::from(end),
        permission | MapPermission::U,
    ) {
        0
    } else {
        -1
    }
}

/// Remove the mappings covering `[start, start + len)`.
pub fn sys_munmap(start: usize, len: usize) -> isize {
    trace!("kernel: sys_munmap");
    if start % PAGE_SIZE != 0 {
        return -1;
    }
    let Some(end) = start.checked_add(len) else {
        return -1;
    };
    if end > USER_VA_LIMIT {
        return -1;
    }
    if munmap_current(VirtAddr::from(start), VirtAddr::from(end)) {
        0
    } else {
        -1
    }
}
/// change data segment size
pub fn sys_sbrk(size: i32) -> isize {
    trace!("kernel: sys_sbrk");
    if let Some(old_brk) = change_program_brk(size) {
        old_brk as isize
    } else {
        -1
    }
}
