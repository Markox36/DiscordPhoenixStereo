//! Minimal libc surface (zero external crates).

use core::ffi::{c_char, c_int, c_void};

#[repr(C)]
pub struct DlPhdrInfo {
    pub addr: u64,
    pub name: *const c_char,
    pub phdr: *const u8,
    pub phnum: u16,
}

pub const PROT_READ: c_int = 1;
pub const PROT_WRITE: c_int = 2;
pub const PROT_EXEC: c_int = 4;
pub const MAP_PRIVATE: c_int = 2;
pub const MAP_ANONYMOUS: c_int = 0x20;
pub const PAGE: usize = 4096;

unsafe extern "C" {
    pub fn dl_iterate_phdr(
        cb: unsafe extern "C" fn(*mut DlPhdrInfo, usize, *mut c_void) -> c_int,
        data: *mut c_void,
    ) -> c_int;
    pub fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    pub fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void;
    pub fn getpid() -> c_int;
}
