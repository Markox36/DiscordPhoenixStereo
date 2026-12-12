//! Read-only view of an ELF64 x86-64 shared object, either parsed from a file on disk
//! or borrowed from a library already mapped into this process.

use std::collections::HashMap;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_GNU_EH_FRAME: u32 = 0x6474_e550;
const PF_X: u32 = 1;
const PHDR_SIZE: usize = 56;

#[derive(Clone, Copy)]
struct Seg {
    va: u64,
    ptr: *const u8,
    len: usize,
    exec: bool,
}

pub struct Image {
    _owner: Option<Vec<u8>>,
    segs: Vec<Seg>,
    /// Load bias: 0 for a file image, `dlpi_addr` for an in-process image.
    pub bias: u64,
    /// `R_X86_64_RELATIVE` slots (file images only): slot vaddr -> link-time target.
    rel: HashMap<u64, u64>,
    /// Sorted function entry points from `.eh_frame_hdr` (vaddrs).
    fns: Vec<u64>,
}

// Segments point into `_owner` or into a mapped library that outlives the process use.
unsafe impl Send for Image {}
unsafe impl Sync for Image {}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

struct Phdr {
    ty: u32,
    flags: u32,
    off: u64,
    va: u64,
    filesz: u64,
}

fn parse_phdrs(b: &[u8], n: usize) -> Vec<Phdr> {
    (0..n)
        .map(|i| {
            let o = i * PHDR_SIZE;
            Phdr { ty: u32le(b, o), flags: u32le(b, o + 4), off: u64le(b, o + 8), va: u64le(b, o + 16), filesz: u64le(b, o + 32) }
        })
        .collect()
}

impl Image {
    pub fn from_file(bytes: Vec<u8>) -> Result<Image, String> {
        if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" || bytes[4] != 2 || u16le(&bytes, 18) != 62 {
            return Err("not an ELF64 x86-64 object".into());
        }
        let (phoff, phnum) = (u64le(&bytes, 32) as usize, u16le(&bytes, 56) as usize);
        let end = phoff.checked_add(phnum * PHDR_SIZE).filter(|&e| e <= bytes.len()).ok_or("truncated program headers")?;
        let phdrs = parse_phdrs(&bytes[phoff..end], phnum);
        let base = bytes.as_ptr();
        let mut segs = Vec::new();
        for p in phdrs.iter().filter(|p| p.ty == PT_LOAD) {
            let (off, len) = (p.off as usize, p.filesz as usize);
            if off.checked_add(len).is_none_or(|e| e > bytes.len()) {
                return Err("segment outside file".into());
            }
            segs.push(Seg { va: p.va, ptr: unsafe { base.add(off) }, len, exec: p.flags & PF_X != 0 });
        }
        let mut img = Image { _owner: Some(bytes), segs, bias: 0, rel: HashMap::new(), fns: Vec::new() };
        let eh = phdrs.iter().find(|p| p.ty == PT_GNU_EH_FRAME).ok_or("no PT_GNU_EH_FRAME")?.va;
        img.fns = img.parse_eh_frame_hdr(eh)?;
        if let Some(d) = phdrs.iter().find(|p| p.ty == PT_DYNAMIC) {
            img.parse_relative_relocs(d.va, d.filesz as usize);
        }
        Ok(img)
    }

    /// # Safety
    /// `phdr`/`phnum` must be the program headers of a library mapped at `bias` for as long as the
    /// `Image` is used (`dl_iterate_phdr` data for a library that is never unloaded).
    pub unsafe fn from_memory(bias: u64, phdr: *const u8, phnum: usize) -> Result<Image, String> {
        let phdrs = parse_phdrs(unsafe { core::slice::from_raw_parts(phdr, phnum * PHDR_SIZE) }, phnum);
        let segs = phdrs
            .iter()
            .filter(|p| p.ty == PT_LOAD)
            .map(|p| Seg { va: p.va, ptr: bias.wrapping_add(p.va) as *const u8, len: p.filesz as usize, exec: p.flags & PF_X != 0 })
            .collect();
        let mut img = Image { _owner: None, segs, bias, rel: HashMap::new(), fns: Vec::new() };
        let eh = phdrs.iter().find(|p| p.ty == PT_GNU_EH_FRAME).ok_or("no PT_GNU_EH_FRAME")?.va;
        img.fns = img.parse_eh_frame_hdr(eh)?;
        Ok(img)
    }

    pub fn read(&self, va: u64, len: usize) -> Option<&[u8]> {
        let end = va.checked_add(len as u64)?;
        let s = self.segs.iter().find(|s| va >= s.va && end <= s.va + s.len as u64)?;
        Some(unsafe { core::slice::from_raw_parts(s.ptr.add((va - s.va) as usize), len) })
    }

    /// The executable `PT_LOAD` segment: (vaddr, bytes).
    pub fn text(&self) -> Option<(u64, &[u8])> {
        let s = self.segs.iter().filter(|s| s.exec).max_by_key(|s| s.len)?;
        Some((s.va, unsafe { core::slice::from_raw_parts(s.ptr, s.len) }))
    }

    pub fn fn_start(&self, va: u64) -> Option<u64> {
        let i = self.fns.partition_point(|&f| f <= va);
        i.checked_sub(1).map(|i| self.fns[i])
    }

    pub fn fn_end(&self, va: u64) -> Option<u64> {
        let (tva, t) = self.text()?;
        let i = self.fns.partition_point(|&f| f <= va);
        Some(self.fns.get(i).copied().unwrap_or(tva + t.len() as u64))
    }

    /// Machine code of the function containing `va`.
    pub fn fn_body(&self, va: u64) -> Option<(u64, &[u8])> {
        let s = self.fn_start(va)?;
        Some((s, self.read(s, (self.fn_end(va)? - s) as usize)?))
    }

    /// Link-time address stored in a relocated GOT/data slot.
    pub fn slot_target(&self, slot: u64) -> Option<u64> {
        if !self.rel.is_empty() {
            return self.rel.get(&slot).copied();
        }
        let v = u64le(self.read(slot, 8)?, 0);
        v.checked_sub(self.bias)
    }

    fn parse_eh_frame_hdr(&self, hdr: u64) -> Result<Vec<u64>, String> {
        let h = self.read(hdr, 4).ok_or("eh_frame_hdr unreadable")?;
        let (ver, ptr_enc, cnt_enc, tab_enc) = (h[0], h[1], h[2], h[3]);
        if ver != 1 || cnt_enc != 0x03 || tab_enc != 0x3b {
            return Err(format!("unsupported eh_frame_hdr encoding {ver}/{ptr_enc:#x}/{cnt_enc:#x}/{tab_enc:#x}"));
        }
        let ptr_len = match ptr_enc {
            0xff => 0,
            e if e & 0x0f == 0x03 || e & 0x0f == 0x0b => 4,
            e if e & 0x0f == 0x04 || e & 0x0f == 0x0c => 8,
            e => return Err(format!("unsupported eh_frame_ptr encoding {e:#x}")),
        };
        let cnt_va = hdr + 4 + ptr_len;
        let n = u32le(self.read(cnt_va, 4).ok_or("eh_frame_hdr truncated")?, 0) as usize;
        let tab = self.read(cnt_va + 4, n * 8).ok_or("eh_frame table truncated")?;
        let fns: Vec<u64> = (0..n).map(|i| hdr.wrapping_add(u32le(tab, i * 8) as i32 as i64 as u64)).collect();
        if fns.windows(2).any(|w| w[0] > w[1]) {
            return Err("eh_frame table not sorted".into());
        }
        Ok(fns)
    }

    fn parse_relative_relocs(&mut self, dyn_va: u64, dyn_len: usize) {
        let Some(d) = self.read(dyn_va, dyn_len) else { return };
        let (mut rela, mut sz) = (0u64, 0u64);
        for e in d.chunks_exact(16) {
            match u64le(e, 0) {
                7 => rela = u64le(e, 8),
                8 => sz = u64le(e, 8),
                _ => {}
            }
        }
        let Some(r) = self.read(rela, sz as usize) else { return };
        let rel: HashMap<u64, u64> = r
            .chunks_exact(24)
            .filter(|e| u64le(e, 8) & 0xffff_ffff == 8) // R_X86_64_RELATIVE
            .map(|e| (u64le(e, 0), u64le(e, 16)))
            .collect();
        self.rel = rel;
    }
}
