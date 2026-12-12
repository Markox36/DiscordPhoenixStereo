//! Makes *every* start of Discord Phoenix patched (menu, autostart, `discord://` links, the
//! relaunch after an update): they all end in the install's tiny `Discord` shell script, which
//! we wrap so it preloads the hook. The original is saved next to it and restored on uninstall.
//! The hook is all-or-nothing and the script skips a missing hook, so a stale wrapper is harmless.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub const MARKER: &str = "# phoenix-stereo wrapper";
const BACKUP: &str = "Discord.phoenix-stereo.orig";
const STOCK: &str = "#!/bin/sh\nexec \"$(dirname \"$0\")/bin/discord-phoenix\" \"$@\"\n";

fn script(hook: &Path) -> Result<String, String> {
    let h = hook.display().to_string();
    if h.contains(['"', '$', '`', '\\', '\n']) {
        return Err(format!("hook path {h:?} contains shell metacharacters"));
    }
    Ok(format!(
        "#!/bin/sh\n{MARKER} (undo with `phoenix-stereo uninstall`)\nHOOK=\"{h}\"\n[ -f \"$HOOK\" ] && export LD_PRELOAD=\"$HOOK${{LD_PRELOAD:+:$LD_PRELOAD}}\"\nexec \"$(dirname \"$0\")/bin/discord-phoenix\" \"$@\"\n"
    ))
}

pub fn is_wrapped(launcher: &Path) -> bool {
    std::fs::read_to_string(launcher).is_ok_and(|s| s.contains(MARKER))
}

fn write_exec(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp-phoenix-stereo");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Wraps `launcher` to preload `hook`. Returns whether the file changed.
pub fn wrap(launcher: &Path, hook: &Path) -> Result<bool, String> {
    let want = script(hook)?;
    let cur = std::fs::read_to_string(launcher).map_err(|e| format!("{}: {e}", launcher.display()))?;
    if cur == want {
        return Ok(false);
    }
    let backup = launcher.with_file_name(BACKUP);
    if !cur.contains(MARKER) && !backup.exists() {
        std::fs::write(&backup, &cur).map_err(|e| format!("{}: {e}", backup.display()))?;
    }
    write_exec(launcher, &want)?;
    Ok(true)
}

/// Restores the original launcher. Returns whether the file changed.
pub fn unwrap(launcher: &Path) -> Result<bool, String> {
    if !is_wrapped(launcher) {
        return Ok(false);
    }
    let backup = launcher.with_file_name(BACKUP);
    if backup.exists() {
        std::fs::rename(&backup, launcher).map_err(|e| e.to_string())?;
    } else {
        write_exec(launcher, STOCK)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_is_idempotent_and_unwrap_restores_the_original_bytes() {
        let d = std::env::temp_dir().join(format!("phx-wrap-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let l = d.join("Discord");
        std::fs::write(&l, STOCK).unwrap();
        let hook = Path::new("/home/u/.local/share/phoenix-stereo/libphoenix_stereo_hook.so");
        assert!(wrap(&l, hook).unwrap() && is_wrapped(&l));
        assert!(!wrap(&l, hook).unwrap(), "second wrap must be a no-op");
        assert_eq!(std::fs::read_to_string(d.join(BACKUP)).unwrap(), STOCK, "backup must stay the original");
        assert!(unwrap(&l).unwrap());
        assert_eq!(std::fs::read_to_string(&l).unwrap(), STOCK);
        assert!(!d.join(BACKUP).exists() && !unwrap(&l).unwrap());
        assert!(wrap(&l, Path::new("/x/$(evil)/h.so")).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }
}
