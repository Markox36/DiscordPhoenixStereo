//! Structural resolver for the 8 hook sites in Discord Phoenix's Linux
//! `libdiscord_media_core.so` (stripped Rust/LTO ELF + vendored libopus).
//!
//! Anchors are constants, struct offsets and the call graph, never register allocation or
//! absolute addresses. Function bounds come from `.eh_frame_hdr`. Any anchor that does not
//! match exactly one function yields an `Err`, so a changed build never hooks a wrong site.

use std::collections::BTreeSet;

use crate::image::Image;
use crate::pattern::Pat;

pub const OPUS_ENCODER_NEW: &str = "OpusEncoder::new";
pub const OPUS_ENCODER_CREATE: &str = "opus_encoder_create";
pub const OPUS_ENCODER_CTL: &str = "opus_encoder_ctl";
pub const OPUS_ENCODE_FLOAT: &str = "opus_encode_float";
pub const CONN_SET_CODECS: &str = "Conn::set_codecs";
pub const VOICE_PROC_CONFIGURE: &str = "VoiceProcessingStage::configure";
pub const APM_PROCESS_CAPTURE: &str = "AudioProcessing::process_capture";
pub const CAPTURE_CONSUMER: &str = "capture_format_consumer";

pub struct Entry {
    pub name: &'static str,
    pub addr: Result<u64, String>,
}

pub struct Resolved {
    pub entries: Vec<Entry>,
    /// Offset of the `u16` capture channel count in the struct passed to `CAPTURE_CONSUMER`.
    pub capture_ch_off: Option<usize>,
}

impl Resolved {
    pub fn get(&self, name: &str) -> Option<u64> {
        self.entries.iter().find(|e| e.name == name).and_then(|e| e.addr.as_ref().ok().copied())
    }
    pub fn ok_count(&self) -> usize {
        self.entries.iter().filter(|e| e.addr.is_ok()).count()
    }
    pub fn all_ok(&self) -> bool {
        self.ok_count() == self.entries.len()
    }
}

struct Ctx<'a> {
    img: &'a Image,
    tva: u64,
    text: &'a [u8],
}

impl Ctx<'_> {
    fn scan(&self, p: &Pat) -> Vec<u64> {
        p.find_all(self.text).into_iter().map(|o| self.tva + o as u64).collect()
    }

    fn body(&self, va: u64) -> Result<(u64, &[u8]), String> {
        self.img.fn_body(va).ok_or_else(|| format!("no function bounds at {va:#x}"))
    }

    fn fns_with(&self, p: &Pat) -> BTreeSet<u64> {
        self.scan(p).into_iter().filter_map(|a| self.img.fn_start(a)).collect()
    }

    /// Target of the `ff 15 disp32` GOT call located at `va`.
    fn got_call(&self, va: u64) -> Result<u64, String> {
        let b = self.img.read(va, 6).ok_or("call site unreadable")?;
        if b[0] != 0xff || b[1] != 0x15 {
            return Err(format!("no GOT call at {va:#x}"));
        }
        let slot = (va + 6).wrapping_add(i32::from_le_bytes(b[2..6].try_into().unwrap()) as i64 as u64);
        self.img.slot_target(slot).ok_or_else(|| format!("GOT slot {slot:#x} has no target"))
    }

    fn has(&self, fn_va: u64, p: &Pat) -> Result<bool, String> {
        Ok(p.find_first(self.body(fn_va)?.1).is_some())
    }

    fn resolve_opus(&self) -> [Result<u64, String>; 4] {
        // OpusEncoder::new sets the initial 64 kbps bitrate: `mov edx,2; mov ecx,64000; call [GOT]`.
        let site = match unique(self.scan(&Pat::new("ba 02 00 00 00 b9 00 fa 00 00 ff 15")), "OpusEncoder::new anchor") {
            Ok(s) => s,
            Err(e) => return [Err(e.clone()), Err(e.clone()), Err(e.clone()), self.encode_float()],
        };
        let new = self.img.fn_start(site).ok_or_else(|| "no bounds for OpusEncoder::new".to_string());
        let chain = (|| -> Result<(u64, u64), String> {
            let new_va = *new.as_ref().map_err(|e| e.clone())?;
            // first call: `mov esi,4(48 kHz); mov ecx,edx; call [GOT]` -> Encoder::new wrapper -> opus_encoder_create
            let (nva, nb) = self.body(new_va)?;
            let o = Pat::new("be 04 00 00 00 ?? ?? ff 15").find_first(nb).ok_or("Encoder::new call not found")?;
            let wrapper = self.got_call(nva + o as u64 + 7)?;
            let (wva, wb) = self.body(wrapper)?;
            let o = Pat::new("48 8d 4c 24 ?? ff 15").find_first(wb).ok_or("opus_encoder_create call not found")?;
            let create = self.got_call(wva + o as u64 + 5)?;
            if !self.has(create, &Pat::new("81 ff 80 bb 00 00"))? {
                return Err(format!("{create:#x} does not check Fs == 48000"));
            }
            // set_bitrate wrapper (the call after the anchor): `mov esi,0xfa2; ...; call [GOT]` -> opus_encoder_ctl
            let bitrate = self.got_call(site + 10)?;
            let (bva, bb) = self.body(bitrate)?;
            let o = Pat::new("be a2 0f 00 00").find_first(bb).ok_or("OPUS_SET_BITRATE not found")?;
            let tail = &bb[o + 5..(o + 5 + 12).min(bb.len())];
            let c = Pat::new("ff 15").find_first(tail).ok_or("opus_encoder_ctl call not found")?;
            let ctl = self.got_call(bva + (o + 5 + c) as u64)?;
            if !self.has(ctl, &Pat::new("81 fe 1e 27 00 00"))? {
                return Err(format!("{ctl:#x} is not opus_encoder_ctl"));
            }
            Ok((create, ctl))
        })();
        let (create, ctl) = match chain {
            Ok((a, b)) => (Ok(a), Ok(b)),
            Err(e) => (Err(e.clone()), Err(e)),
        };
        [new, create, ctl, self.encode_float()]
    }

    fn encode_float(&self) -> Result<u64, String> {
        // the only caller of opus_encode_native: `mov r9d,0x18; push 1; push r11; push r10; push -2; push 0; push rax; push rsi; call`
        let p = Pat::new("41 b9 18 00 00 00 6a 01 41 50&f8 41 50&f8 6a fe 6a 00 50 56 e8");
        let fns: BTreeSet<u64> = self.scan(&p).into_iter().filter_map(|a| self.img.fn_start(a)).collect();
        unique(fns, "opus_encode_float anchor")
    }

    fn set_codecs(&self) -> Result<u64, String> {
        // selection is arg2 (rsi): [rsi+0x28], [rsi+0x30], lea [rsi+0x38], shl 5, cmp r8, [reg+0x58] (stereo_send)
        let lea = Pat::new("48&fb 8d 46&c7 38");
        let need = [
            Pat::new("48&fb 8b 46&c7 28"),
            Pat::new("48&fb 8b 46&c7 30"),
            Pat::new("48&fe c1 e0&f8 05"),
            Pat::new("3a 40&c0 58"),
        ];
        let spill = Pat::new("44 89 44 24 ??"); // spills a5 (r8d) in the prologue
        let hits: BTreeSet<u64> = self
            .fns_with(&lea)
            .into_iter()
            .filter(|&f| {
                let Ok((_, b)) = self.body(f) else { return false };
                need.iter().all(|p| p.find_first(b).is_some()) && spill.find_first(&b[..b.len().min(0x40)]).is_some()
            })
            .collect();
        unique(hits, "Conn::set_codecs anchor")
    }

    /// Whether the function at `fn_va` has a `lea r64, [rip+d]` pointing at `s`.
    fn refs_str(&self, fn_va: u64, s: &[u8]) -> bool {
        let Ok((va, b)) = self.body(fn_va) else { return false };
        Pat::new("48&fb 8d 05&c7 ?? ?? ?? ??").find_all(b).into_iter().any(|o| {
            let d = i32::from_le_bytes(b[o + 3..o + 7].try_into().unwrap());
            self.img.read((va + o as u64 + 7).wrapping_add(d as i64 as u64), s.len()) == Some(s)
        })
    }

    /// The consumer and the offset of its channel count.
    fn consumer(&self) -> Result<(u64, usize), String> {
        // movzx r32, word [this+off] followed by cmp r16, 2 (clamp capture channels to 1..2), in the
        // function that reports the "capture channels" restart reason. `off` moves between builds.
        let load = Pat::new("0f b7 80&c0 ?? ?? ?? ??");
        let clamp = Pat::new("66 83 f8&f8 02");
        let hits: BTreeSet<(u64, usize)> = self
            .scan(&load)
            .into_iter()
            .filter_map(|a| {
                let o = (a - self.tva) as usize;
                let t = &self.text[o..(o + 0x24).min(self.text.len())];
                // rm == 4 has a SIB byte before the displacement
                if t[2] & 7 == 4 || clamp.find_first(t).is_none() {
                    return None;
                }
                Some((self.img.fn_start(a)?, u32::from_le_bytes(t[3..7].try_into().unwrap()) as usize))
            })
            .filter(|&(f, _)| self.refs_str(f, b"capture channels"))
            .collect();
        unique(hits, "capture-format consumer anchor")
    }
}

fn unique<T: Copy>(hits: impl IntoIterator<Item = T>, what: &str) -> Result<T, String> {
    let v: Vec<T> = hits.into_iter().collect();
    match v.len() {
        1 => Ok(v[0]),
        0 => Err(format!("{what}: no match")),
        n => Err(format!("{what}: {n} matches")),
    }
}

pub fn resolve(img: &Image) -> Resolved {
    let Some((tva, text)) = img.text() else {
        let e = || Err("no executable segment".to_string());
        return Resolved {
            entries: [OPUS_ENCODER_NEW, OPUS_ENCODER_CREATE, OPUS_ENCODER_CTL, OPUS_ENCODE_FLOAT, CONN_SET_CODECS, VOICE_PROC_CONFIGURE, APM_PROCESS_CAPTURE, CAPTURE_CONSUMER]
                .map(|name| Entry { name, addr: e() })
                .into(),
            capture_ch_off: None,
        };
    };
    let c = Ctx { img, tva, text };
    let [new, create, ctl, enc] = c.resolve_opus();
    let vp = unique(
        c.fns_with(&Pat::new("48 8b 86&c7 30 06 00 00"))
            .intersection(&c.fns_with(&Pat::new("80&c0 7b 06 00 00")))
            .copied()
            .collect::<BTreeSet<_>>()
            .intersection(&c.fns_with(&Pat::new("80&c0 7e 06 00 00")))
            .copied(),
        "VoiceProcessingStage::configure anchor",
    );
    let apm = unique(
        c.fns_with(&Pat::new("48&fb 8b 86&c7 88 04 00 00"))
            .intersection(&c.fns_with(&Pat::new("48&f8 69 c0&c0 e0 01 00 00")))
            .copied(),
        "AudioProcessing::process_capture anchor",
    );
    let consumer = c.consumer();
    let capture_ch_off = consumer.as_ref().ok().map(|c| c.1);
    let entries = vec![
        Entry { name: OPUS_ENCODER_NEW, addr: new },
        Entry { name: OPUS_ENCODER_CREATE, addr: create },
        Entry { name: OPUS_ENCODER_CTL, addr: ctl },
        Entry { name: OPUS_ENCODE_FLOAT, addr: enc },
        Entry { name: CONN_SET_CODECS, addr: c.set_codecs() },
        Entry { name: VOICE_PROC_CONFIGURE, addr: vp },
        Entry { name: APM_PROCESS_CAPTURE, addr: apm },
        Entry { name: CAPTURE_CONSUMER, addr: consumer.map(|c| c.0) },
    ];
    Resolved { entries, capture_ch_off }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths;

    /// Pinned to a build mapped by hand; skipped when it is not installed.
    fn check(build: &str, ch_off: usize, want: [(&str, u64); 8]) {
        let Some(inst) = paths::find_installs().into_iter().find(|i| i.dir.ends_with(build)) else { return };
        let img = Image::from_file(std::fs::read(&inst.media_core).unwrap()).unwrap();
        let r = resolve(&img);
        for (name, addr) in want {
            assert_eq!(r.get(name), Some(addr), "{name}: {:?}", r.entries.iter().find(|e| e.name == name).unwrap().addr);
        }
        assert_eq!(r.capture_ch_off, Some(ch_off));
    }

    #[test]
    fn resolves_phoenix_2_0_101321() {
        check(
            "phoenix-2.0.101321",
            0x73c,
            [
                (OPUS_ENCODER_NEW, 0x45d5500),
                (OPUS_ENCODER_CREATE, 0x56970a0),
                (OPUS_ENCODER_CTL, 0x569c8c0),
                (OPUS_ENCODE_FLOAT, 0x569c750),
                (CONN_SET_CODECS, 0x473bc60),
                (VOICE_PROC_CONFIGURE, 0x589fe30),
                (APM_PROCESS_CAPTURE, 0x5836a60),
                (CAPTURE_CONSUMER, 0x4655b70),
            ],
        );
    }

    #[test]
    fn resolves_phoenix_2_0_102204() {
        check(
            "phoenix-2.0.102204",
            0x824,
            [
                (OPUS_ENCODER_NEW, 0x4871140),
                (OPUS_ENCODER_CREATE, 0x5e13f70),
                (OPUS_ENCODER_CTL, 0x5e19790),
                (OPUS_ENCODE_FLOAT, 0x5e19620),
                (CONN_SET_CODECS, 0x49e1440),
                (VOICE_PROC_CONFIGURE, 0x601e480),
                (APM_PROCESS_CAPTURE, 0x5fb5070),
                (CAPTURE_CONSUMER, 0x48f4c40),
            ],
        );
    }
}
