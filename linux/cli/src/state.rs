//! "Is the stereo patch actually active right now?" Combines what is running (/proc), what the
//! hook reports (status file) and whether the newest installed Discord build is still compatible.

use std::path::Path;
use std::time::SystemTime;

use phoenix_stereo_linux_core::image::Image;
use phoenix_stereo_linux_core::paths;
use phoenix_stereo_linux_core::resolve;

pub const HOOK_LIB: &str = "libphoenix_stereo_hook";

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum State {
    /// Discord Phoenix is running with 8/8 hooks. `stereo`: last verdict of the mic signal, if encoding.
    Patched { pid: u32, version: String, stereo: Option<bool> },
    /// Discord Phoenix is running but the patch is not active.
    Unpatched { pid: u32, reason: String },
    /// Not running; the newest installed build resolves 8/8, so the next `launch` will be patched.
    Ready { version: String, wrapped: bool },
    /// Not running; the newest installed build does not match the patch (usually after a Discord update).
    Incompatible { version: String, reason: String },
    NoInstall,
}

impl State {
    pub fn is_problem(&self) -> bool {
        matches!(self, State::Unpatched { .. } | State::Incompatible { .. } | State::NoInstall)
    }

    pub fn describe(&self) -> String {
        match self {
            State::Patched { pid, version, stereo } => format!(
                "PATCHED: Discord Phoenix {version} (pid {pid}) is running with 8/8 hooks{}",
                match stereo {
                    Some(true) => "; mic signal is true stereo",
                    Some(false) => "; mic signal is dual-mono (a mono microphone cannot be stereo)",
                    None => "",
                }
            ),
            State::Unpatched { pid, reason } => format!("NOT PATCHED: Discord Phoenix (pid {pid}) is running without stereo: {reason}"),
            State::Ready { version, wrapped: true } => format!("READY: Discord Phoenix {version} is not running; every start will be patched"),
            State::Ready { version, wrapped: false } => format!("READY: Discord Phoenix {version} is not running; `phoenix-stereo launch` will patch it (`phoenix-stereo install` patches every start)"),
            State::Incompatible { version, reason } => {
                format!("INCOMPATIBLE: Discord Phoenix {version} does not match the patch ({reason}); stereo stays off until the patch is updated")
            }
            State::NoInstall => "no Discord Phoenix install found under ~/.config/discord*/phoenix-*".into(),
        }
    }
}

fn ppid(pid: u32) -> Option<u32> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    s[s.rfind(')')? + 2..].split(' ').nth(1)?.parse().ok()
}

/// Main `discord-phoenix` processes (children of the same binary are skipped): (pid, version dir name).
pub fn running_phoenix() -> Vec<(u32, String)> {
    let mut all: Vec<(u32, String)> = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else { return all };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) else { continue };
        if exe.file_name().is_some_and(|n| n == "discord-phoenix") {
            let ver = exe.ancestors().nth(2).and_then(Path::file_name).map(|n| n.to_string_lossy().trim_start_matches("phoenix-").to_string()).unwrap_or_default();
            all.push((pid, ver));
        }
    }
    let pids: Vec<u32> = all.iter().map(|p| p.0).collect();
    all.retain(|(pid, _)| !ppid(*pid).is_some_and(|pp| pids.contains(&pp)));
    all.sort();
    all
}

fn hook_mapped(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/maps")).is_ok_and(|m| m.contains(HOOK_LIB))
}

fn status_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(str::to_string)
}

fn fresh_status() -> Option<String> {
    let p = paths::status_path();
    let age = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok())?;
    (age.as_secs() < 6).then(|| std::fs::read_to_string(p).ok()).flatten()
}

pub fn detect() -> State {
    let installs = paths::find_installs();
    let Some(newest) = installs.first() else { return State::NoInstall };
    if let Some((pid, version)) = running_phoenix().into_iter().next() {
        if !hook_mapped(pid) {
            return State::Unpatched { pid, reason: "it was started without the hook (use `phoenix-stereo launch` or the \"Discord Phoenix (Stereo)\" menu entry)".into() };
        }
        let st = fresh_status();
        let mine = st.as_deref().filter(|s| status_field(s, "pid").and_then(|p| p.parse().ok()) == Some(pid));
        return match mine {
            Some(s) if status_field(s, "hooks_active").as_deref() == Some("8") => {
                let stereo = (status_field(s, "encoding").as_deref() == Some("true")).then(|| status_field(s, "true_stereo").as_deref() == Some("true"));
                State::Patched { pid, version, stereo }
            }
            Some(s) => {
                let err = status_field(s, "error").filter(|e| !e.is_empty()).unwrap_or_else(|| "hooks not installed".into());
                State::Unpatched { pid, reason: format!("the hook is loaded but inactive: {err}") }
            }
            None => State::Unpatched { pid, reason: "the hook is loaded but not reporting (still starting, or PHOENIX_STEREO_DIR differs)".into() },
        };
    }
    let version = newest.dir.file_name().map(|n| n.to_string_lossy().trim_start_matches("phoenix-").to_string()).unwrap_or_default();
    match std::fs::read(&newest.media_core).map_err(|e| e.to_string()).and_then(Image::from_file) {
        Ok(img) => {
            let r = resolve::resolve(&img);
            match r.entries.iter().find_map(|e| e.addr.as_ref().err()) {
                None => State::Ready { version, wrapped: crate::wrapper::is_wrapped(&newest.launcher) },
                Some(reason) => State::Incompatible { version, reason: reason.clone() },
            }
        }
        Err(reason) => State::Incompatible { version, reason },
    }
}
