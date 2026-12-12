//! x86-64 inline hook: 14-byte absolute `jmp [rip+0]` at the target, relocated prologue in a
//! trampoline page. The caller guarantees `stolen` ends on an instruction boundary and the
//! stolen bytes contain no RIP-relative operands or branches (`calc_stolen_len`).

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::sys::*;

pub const JMP_LEN: usize = 14;

fn jmp_stub(dst: usize) -> [u8; JMP_LEN] {
    let mut s = [0u8; JMP_LEN];
    s[..6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
    s[6..].copy_from_slice(&dst.to_le_bytes());
    s
}

/// # Safety
/// `target` must point to `stolen` (>= 14) bytes of mapped, executable, page-aligned-or-not code
/// satisfying the contract above. Other threads should not be executing inside the stolen bytes.
pub unsafe fn install(target: *mut u8, detour: usize, stolen: usize, orig_slot: &AtomicUsize) -> Result<(), String> {
    if stolen < JMP_LEN || stolen > 32 {
        return Err(format!("bad stolen length {stolen}"));
    }
    unsafe {
        let tramp = mmap(core::ptr::null_mut(), PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) as *mut u8;
        if tramp as isize == -1 {
            return Err("mmap trampoline failed".into());
        }
        core::ptr::copy_nonoverlapping(target, tramp, stolen);
        core::ptr::copy_nonoverlapping(jmp_stub(target as usize + stolen).as_ptr(), tramp.add(stolen), JMP_LEN);
        if mprotect(tramp as *mut _, PAGE, PROT_READ | PROT_EXEC) != 0 {
            return Err("mprotect trampoline failed".into());
        }
        orig_slot.store(tramp as usize, Ordering::Release);

        let start = target as usize & !(PAGE - 1);
        let end = (target as usize + stolen + PAGE - 1) & !(PAGE - 1);
        if mprotect(start as *mut _, end - start, PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
            return Err("mprotect target failed".into());
        }
        core::ptr::copy_nonoverlapping(jmp_stub(detour).as_ptr(), target, JMP_LEN);
        core::ptr::write_bytes(target.add(JMP_LEN), 0xcc, stolen - JMP_LEN);
        let r = mprotect(start as *mut _, end - start, PROT_READ | PROT_EXEC);
        if r != 0 {
            return Err("mprotect restore failed".into());
        }
    }
    Ok(())
}
