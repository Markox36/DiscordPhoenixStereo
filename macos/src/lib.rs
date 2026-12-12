//! macOS support for Phoenix Stereo: verifies and applies the byte patches to the arm64
//! `libdiscord_media_core.dylib` shipped with the official Discord Phoenix app.

pub mod patches;

use patches::{PATCHES, Patch};

const MH_MAGIC_64: u32 = 0xfeed_facf;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    /// Every site holds its original bytes.
    Original,
    /// Every site holds the patched bytes.
    Patched,
}

fn word(img: &[u8], at: usize) -> Option<u32> {
    img.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn site<'a>(img: &'a [u8], p: &Patch) -> Result<&'a [u8], String> {
    img.get(p.offset..p.offset + p.old.len()).ok_or_else(|| format!("image too small for site {:#x}", p.offset))
}

/// Classifies the image. Anything that is neither fully original nor fully patched is an error,
/// naming the first site that matches neither, so an unsupported build is never touched.
pub fn state(img: &[u8]) -> Result<State, String> {
    if word(img, 0) != Some(MH_MAGIC_64) || word(img, 4) != Some(CPU_TYPE_ARM64) {
        return Err("not a thin arm64 Mach-O image".into());
    }
    let (mut original, mut patched) = (true, true);
    for p in PATCHES {
        let cur = site(img, p)?;
        if cur != p.old {
            original = false;
        }
        if cur != p.new {
            patched = false;
        }
        if !original && !patched {
            return Err(format!("site {:#x} matches neither the original nor the patched bytes: unsupported Discord build or partial patch", p.offset));
        }
    }
    Ok(if original { State::Original } else { State::Patched })
}

/// Applies every patch. Returns `false` when the image was already patched.
pub fn apply(img: &mut [u8]) -> Result<bool, String> {
    match state(img)? {
        State::Patched => Ok(false),
        State::Original => {
            for p in PATCHES {
                img[p.offset..p.offset + p.new.len()].copy_from_slice(p.new);
            }
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(fill: impl Fn(&Patch, &mut [u8])) -> Vec<u8> {
        let end = PATCHES.iter().map(|p| p.offset + p.old.len()).max().unwrap();
        let mut img = vec![0u8; end];
        img[..4].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
        img[4..8].copy_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
        for p in PATCHES {
            fill(p, &mut img[p.offset..p.offset + p.old.len()]);
        }
        img
    }

    #[test]
    fn table_is_well_formed() {
        for w in PATCHES.windows(2) {
            assert!(w[0].offset + w[0].old.len() <= w[1].offset, "overlap at {:#x}", w[1].offset);
        }
        for p in PATCHES {
            assert_eq!(p.old.len(), p.new.len());
            assert_ne!(p.old, p.new);
            assert_eq!(p.offset % 4, 0);
        }
    }

    #[test]
    fn apply_is_idempotent_and_exact() {
        let mut img = image(|p, s| s.copy_from_slice(p.old));
        assert_eq!(state(&img), Ok(State::Original));
        assert_eq!(apply(&mut img), Ok(true));
        assert_eq!(state(&img), Ok(State::Patched));
        assert_eq!(img, image(|p, s| s.copy_from_slice(p.new)));
        assert_eq!(apply(&mut img), Ok(false));
    }

    #[test]
    fn unsupported_build_is_left_untouched() {
        let mut img = image(|p, s| s.copy_from_slice(p.old));
        img[PATCHES[3].offset] ^= 0xff;
        let before = img.clone();
        assert!(apply(&mut img).is_err());
        assert_eq!(img, before);
    }

    #[test]
    fn partial_patch_is_rejected() {
        let mut img = image(|p, s| s.copy_from_slice(p.old));
        let p = &PATCHES[0];
        img[p.offset..p.offset + p.new.len()].copy_from_slice(p.new);
        assert!(apply(&mut img).is_err());
    }
}
