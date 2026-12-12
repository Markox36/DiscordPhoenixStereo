//! Config/state locations and Discord Phoenix install discovery.
//! `PHOENIX_STEREO_DIR` overrides both config and state dirs (used by tests).

use std::path::PathBuf;

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into()))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

fn override_dir() -> Option<PathBuf> {
    std::env::var_os("PHOENIX_STEREO_DIR").map(PathBuf::from)
}

pub fn config_dir() -> PathBuf {
    override_dir().unwrap_or_else(|| xdg("XDG_CONFIG_HOME", ".config").join("phoenix-stereo"))
}

pub fn state_dir() -> PathBuf {
    override_dir().unwrap_or_else(|| xdg("XDG_STATE_HOME", ".local/state").join("phoenix-stereo"))
}

pub fn ini_path() -> PathBuf {
    config_dir().join("phoenix_stereo.ini")
}
pub fn log_path() -> PathBuf {
    state_dir().join("phoenix_stereo.log")
}
pub fn status_path() -> PathBuf {
    state_dir().join("status")
}

pub struct Install {
    pub dir: PathBuf,
    pub media_core: PathBuf,
    pub launcher: PathBuf,
}

/// Discord Phoenix installs (`~/.config/discord{,ptb,canary}/phoenix-*`), newest version first.
pub fn find_installs() -> Vec<Install> {
    let mut found: Vec<(Vec<u64>, Install)> = Vec::new();
    for chan in ["discord", "discordptb", "discordcanary"] {
        let Ok(rd) = std::fs::read_dir(xdg("XDG_CONFIG_HOME", ".config").join(chan)) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(ver) = name.strip_prefix("phoenix-") else { continue };
            let media_core = e.path().join("lib/discord-phoenix/libdiscord_media_core.so");
            if !media_core.is_file() {
                continue;
            }
            let key = ver.split('.').map(|p| p.parse().unwrap_or(0)).collect();
            found.push((key, Install { launcher: e.path().join("Discord"), dir: e.path(), media_core }));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, i)| i).collect()
}
