//! `phoenix-stereo`: verify, launch (LD_PRELOAD), configure and inspect Phoenix Stereo on Linux.
//! Launches Discord Phoenix's own `Discord` wrapper directly; no third-party launcher involved.

mod state;
mod wrapper;

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime};

use state::State;

use phoenix_stereo_linux_core::image::Image;
use phoenix_stereo_linux_core::paths::{self, Install};
use phoenix_stereo_linux_core::resolve::{self, Resolved};
use phoenix_stereo_shared::{calc_stolen_len, StereoConfig};

const HOOK_SO: &str = "libphoenix_stereo_hook.so";
const CONFIG_KEYS: [&str; 10] = [
    "enabled", "gain_db", "cbr", "force_celt", "music_signal", "fullband", "disable_dtx", "complexity", "lsb_depth", "apm_stereo_guard",
];

const USAGE: &str = "\
phoenix-stereo [command]       (no command = launch)

  check                              is the patch active right now? exit 0 = ok, 1 = problem (scriptable)
  watch                              background watcher: desktop notification when the patch is lost/broken
  verify [--so PATH|--install DIR]   resolve the 8 hook sites offline and check every prologue (touches nothing)
  launch [--restart] [--foreground] [--install DIR] [--hook SO] [--force] [-- ARGS...]
                                     verify, then start Discord Phoenix with the hook preloaded
                                     runs in the background (output -> ~/.local/state/phoenix-stereo/discord.log);
                                     --foreground keeps it attached to the terminal; --restart closes a Discord already
                                     running unpatched
  status                             live hook status, config and log location
  gain <dB>                          set mic gain (-12..+30), applied live
  set key=value ...                  edit config (enabled gain_db cbr force_celt music_signal fullband
                                     disable_dtx complexity lsb_depth apm_stereo_guard), applied live
  config                             print the effective config
  install                            one-time setup: patch EVERY start of Discord Phoenix (its launcher script is wrapped,
                                     original kept), menu entry, watcher (autostart); copies to ~/.local/share/phoenix-stereo
  uninstall                          undo all of that, restoring the original launcher (config and logs are kept)
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let r = match args.first().map(String::as_str) {
        None => cmd_launch(&[]),
        Some("check") => cmd_check(),
        Some("watch") => cmd_watch(),
        Some("verify") => cmd_verify(&rest),
        Some("launch") => cmd_launch(&rest),
        Some("status") => cmd_status(),
        Some("gain") => match rest.as_slice() {
            [db] => cmd_set(&[format!("gain_db={}", db.trim_start_matches('+'))]),
            _ => Err("usage: phoenix-stereo gain <dB>".into()),
        },
        Some("set") if !rest.is_empty() => cmd_set(&rest.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
        Some("config") => {
            print!("{}", load_config().to_ini());
            Ok(true)
        }
        Some("install") => cmd_install(),
        Some("uninstall") => cmd_uninstall(),
        _ => {
            print!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

fn opt<'a>(args: &[&'a str], name: &str) -> Option<&'a str> {
    args.iter().position(|a| *a == name).and_then(|i| args.get(i + 1).copied())
}

fn load_config() -> StereoConfig {
    std::fs::read_to_string(paths::ini_path()).map(|t| StereoConfig::from_ini(&t)).unwrap_or_default()
}

// --------------------------------------------------------------------------- verify

fn pick_media_core(args: &[&str]) -> Result<PathBuf, String> {
    if let Some(p) = opt(args, "--so") {
        return Ok(p.into());
    }
    if let Some(d) = opt(args, "--install") {
        return Ok(Path::new(d).join("lib/discord-phoenix/libdiscord_media_core.so"));
    }
    paths::find_installs().into_iter().next().map(|i| i.media_core).ok_or_else(|| "no Discord Phoenix install found under ~/.config/discord*/phoenix-*".into())
}

/// Resolves offline; returns the report and whether every site is resolved and hookable.
fn verify_file(path: &Path, quiet: bool) -> Result<(Resolved, Image, bool), String> {
    let img = Image::from_file(std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)?;
    let r = resolve::resolve(&img);
    let mut ok = true;
    let say = |l: String| {
        if !quiet {
            println!("{l}")
        }
    };
    say(format!("Target: {}", path.display()));
    for e in &r.entries {
        match &e.addr {
            Ok(va) => {
                let stolen = img.read(*va, 32).and_then(calc_stolen_len);
                match stolen {
                    Some(n) => say(format!("  OK    {:34} {va:#010x}  prologue relocatable ({n}B)", e.name)),
                    None => {
                        ok = false;
                        println!("  FAIL  {:34} {va:#010x}  prologue not relocatable", e.name)
                    }
                }
            }
            Err(m) => {
                ok = false;
                println!("  FAIL  {:34} {m}", e.name)
            }
        }
    }
    if !quiet || !ok {
        println!("Result: {}/{} sites resolved, {}", r.ok_count(), r.entries.len(), if ok { "all hookable: safe to launch" } else { "NOT safe: the hook will leave Discord untouched" });
    }
    Ok((r, img, ok))
}

fn cmd_verify(args: &[&str]) -> Result<bool, String> {
    Ok(verify_file(&pick_media_core(args)?, false)?.2)
}

// --------------------------------------------------------------------------- launch

fn locate_hook(args: &[&str]) -> Result<PathBuf, String> {
    let cands = [
        opt(args, "--hook").map(PathBuf::from),
        std::env::var_os("PHOENIX_STEREO_HOOK").map(PathBuf::from),
        std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(HOOK_SO))),
        Some(install_dir().join(HOOK_SO)),
    ];
    cands.into_iter().flatten().find(|p| p.is_file()).ok_or_else(|| format!("{HOOK_SO} not found (build with `cargo build --release` or pass --hook)"))
}

fn pick_install(args: &[&str]) -> Result<Install, String> {
    if let Some(d) = opt(args, "--install") {
        let dir = PathBuf::from(d);
        return Ok(Install { media_core: dir.join("lib/discord-phoenix/libdiscord_media_core.so"), launcher: dir.join("Discord"), dir });
    }
    paths::find_installs().into_iter().next().ok_or_else(|| "no Discord Phoenix install found under ~/.config/discord*/phoenix-*".into())
}

fn cmd_launch(args: &[&str]) -> Result<bool, String> {
    let split = args.iter().position(|a| *a == "--").unwrap_or(args.len());
    let (own, pass) = (&args[..split], args.get(split + 1..).unwrap_or(&[]));
    let inst = pick_install(own)?;
    if !inst.launcher.is_file() {
        return Err(format!("{} not found", inst.launcher.display()));
    }
    // A running Discord keeps whatever it was started with; a second launch would just focus it.
    if let State::Unpatched { pid, reason } = state::detect() {
        if !own.contains(&"--restart") {
            let msg = format!("Discord Phoenix is already running WITHOUT stereo ({reason}). Close it completely (also from the tray) and launch again, or run `phoenix-stereo launch --restart`.");
            notify(true, "Phoenix Stereo: Discord is not patched", &msg);
            return Err(msg);
        }
        println!("Closing the running Discord Phoenix (pid {pid})...");
        let _ = Command::new("kill").arg(pid.to_string()).status();
        for _ in 0..40 {
            if state::running_phoenix().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let (_, _, safe) = verify_file(&inst.media_core, true)?;
    let mut cmd = Command::new(&inst.launcher);
    cmd.args(pass);
    if wrapper::is_wrapped(&inst.launcher) {
        println!("Launching {} (its launcher already preloads the stereo hook)", inst.launcher.display());
    } else if safe || own.contains(&"--force") {
        let hook = locate_hook(own)?;
        let preload = match std::env::var("LD_PRELOAD") {
            Ok(old) if !old.is_empty() => format!("{}:{old}", hook.display()),
            _ => hook.display().to_string(),
        };
        cmd.env("LD_PRELOAD", preload);
        println!("Launching {} with stereo hook {}", inst.launcher.display(), hook.display());
    } else {
        let msg = format!("{}: the stereo patch does not match this Discord build (run `phoenix-stereo verify`). Starting Discord WITHOUT stereo.", inst.dir.display());
        notify(true, "Phoenix Stereo: patch not applied", &msg);
        eprintln!("warning: {msg}");
    }
    if own.contains(&"--foreground") {
        return Err(format!("exec {}: {}", inst.launcher.display(), cmd.exec()));
    }
    // Default: detach from the terminal; Discord's console output goes to a log file.
    let log = paths::state_dir().join("discord.log");
    std::fs::create_dir_all(paths::state_dir()).map_err(|e| e.to_string())?;
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > 5 << 20) {
        let _ = std::fs::remove_file(&log);
    }
    let out = std::fs::OpenOptions::new().create(true).append(true).open(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    cmd.stdin(Stdio::null()).stdout(out.try_clone().map_err(|e| e.to_string())?).stderr(out);
    unsafe {
        // new session: survives closing the terminal that started it
        cmd.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
    cmd.spawn().map_err(|e| format!("{}: {e}", inst.launcher.display()))?;
    println!("Discord Phoenix started in the background (its output: {})", log.display());
    Ok(true)
}

unsafe extern "C" {
    fn setsid() -> i32;
}

// --------------------------------------------------------------------------- check / watch

fn notify(urgent: bool, title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["-a", "Phoenix Stereo", "-u", if urgent { "critical" } else { "normal" }, "-i", "audio-input-microphone", title, body])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn cmd_check() -> Result<bool, String> {
    let s = state::detect();
    println!("{}", s.describe());
    Ok(!s.is_problem())
}

/// A Discord update drops a fresh `phoenix-<version>/` with a pristine launcher: wrap it too.
fn heal_wrappers() {
    let hook = install_dir().join(HOOK_SO);
    if !hook.is_file() {
        return;
    }
    for inst in paths::find_installs() {
        if let Ok(true) = wrapper::wrap(&inst.launcher, &hook) {
            let v = inst.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            notify(false, "Phoenix Stereo: new Discord version", &format!("{} was installed by an update; its launcher is patched again.", v.trim_start_matches("phoenix-")));
        }
    }
}

fn watch_pidfile() -> PathBuf {
    paths::state_dir().join("watch.pid")
}

fn cmd_watch() -> Result<bool, String> {
    std::fs::create_dir_all(paths::state_dir()).map_err(|e| e.to_string())?;
    if let Some(pid) = std::fs::read_to_string(watch_pidfile()).ok().and_then(|t| t.trim().parse::<u32>().ok()) {
        if std::fs::read_to_string(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.contains("phoenix-stereo")) && pid != std::process::id() {
            println!("watcher already running (pid {pid})");
            return Ok(true);
        }
    }
    std::fs::write(watch_pidfile(), std::process::id().to_string()).map_err(|e| e.to_string())?;
    // Notify on every transition between "ok" and each distinct problem; a problem must persist for
    // 3 checks (15 s) so the seconds between starting Discord and the hook reporting do not alarm.
    let mut announced: Option<String> = None;
    let mut candidate: Option<(String, u32)> = None;
    loop {
        heal_wrappers();
        let s = state::detect();
        let key = match &s {
            State::Unpatched { reason, .. } => format!("unpatched:{reason}"),
            State::Incompatible { version, .. } => format!("incompatible:{version}"),
            State::NoInstall => "noinstall".into(),
            State::Patched { .. } => "ok:patched".into(),
            State::Ready { version, .. } => format!("ok:ready:{version}"),
        };
        let seen = match candidate.take() {
            Some((k, n)) if k == key => n + 1,
            _ => 1,
        };
        candidate = Some((key.clone(), seen));
        if seen >= if s.is_problem() { 3 } else { 1 } && announced.as_deref() != Some(&key) {
            let first = announced.is_none();
            announced = Some(key.clone());
            match (&s, first) {
                (State::Patched { .. }, true) | (State::Ready { .. }, true) => {}
                (State::Patched { .. }, false) => notify(false, "Phoenix Stereo: patch active", &s.describe()),
                (State::Ready { .. }, false) => notify(false, "Phoenix Stereo: ready", &s.describe()),
                _ => notify(true, "Phoenix Stereo: patch not active", &s.describe()),
            }
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

// --------------------------------------------------------------------------- status / config

fn cmd_status() -> Result<bool, String> {
    println!("{}", state::detect().describe());
    if let Some(i) = paths::find_installs().first() {
        println!("Launcher: {} ({})", i.launcher.display(), if wrapper::is_wrapped(&i.launcher) { "wrapped: every start is patched" } else { "stock: only `phoenix-stereo launch` patches" });
    }
    let cfg = load_config();
    println!("Config  : {} (enabled={} gain={:+}dB)", paths::ini_path().display(), cfg.enabled, cfg.gain_db);
    println!("Log     : {}", paths::log_path().display());
    let p = paths::status_path();
    let age = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
    match (std::fs::read_to_string(&p), age) {
        (Ok(s), Some(a)) if a.as_secs() < 5 => {
            println!("Hook    : RUNNING");
            print!("{s}");
            Ok(true)
        }
        _ => {
            println!("Hook    : not running (no fresh status; start Discord with `phoenix-stereo launch`)");
            Ok(false)
        }
    }
}

fn cmd_set(kv: &[String]) -> Result<bool, String> {
    let mut text = std::fs::read_to_string(paths::ini_path()).unwrap_or_default();
    for item in kv {
        let key = item.split_once('=').map(|(k, _)| k.trim()).ok_or_else(|| format!("expected key=value, got '{item}'"))?;
        if !CONFIG_KEYS.contains(&key) {
            return Err(format!("unknown key '{key}' (valid: {})", CONFIG_KEYS.join(" ")));
        }
        text.push_str(&format!("\n{item}\n"));
    }
    let cfg = StereoConfig::from_ini(&text); // later lines win, values are clamped
    std::fs::create_dir_all(paths::config_dir()).map_err(|e| e.to_string())?;
    std::fs::write(paths::ini_path(), cfg.to_ini()).map_err(|e| e.to_string())?;
    println!("{} updated (applies live to a running Discord)", paths::ini_path().display());
    Ok(true)
}

// --------------------------------------------------------------------------- install

fn install_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/phoenix-stereo")
}

fn home_join(rel: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rel)
}

fn desktop_path() -> PathBuf {
    home_join(".local/share/applications/discord-phoenix-stereo.desktop")
}

/// `~/.local/bin/phoenix-stereo` -> installed binary, so the command works from any terminal.
fn bin_link_path() -> PathBuf {
    home_join(".local/bin/phoenix-stereo")
}

fn autostart_path() -> PathBuf {
    home_join(".config/autostart/phoenix-stereo-watch.desktop")
}

fn write_file(path: &Path, text: String) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn cmd_install() -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let hook = locate_hook(&[])?;
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (dst_exe, dst_hook) = (dir.join("phoenix-stereo"), dir.join(HOOK_SO));
    for (src, dst) in [(&exe, &dst_exe), (&hook, &dst_hook)] {
        if src != dst {
            // replace via rename so a running process keeps its mapped copy intact
            let tmp = dst.with_extension("new");
            std::fs::copy(src, &tmp).and_then(|_| std::fs::rename(&tmp, dst)).map_err(|e| format!("{}: {e}", dst.display()))?;
        }
    }
    write_file(
        &desktop_path(),
        format!(
            "[Desktop Entry]\nType=Application\nName=Discord Phoenix (Stereo)\nComment=Official Discord Phoenix with Phoenix Stereo preloaded\nExec=\"{}\" launch\nIcon=discord\nTerminal=false\nCategories=Network;InstantMessaging;\nStartupWMClass=discord\n",
            dst_exe.display()
        ),
    )?;
    write_file(
        &autostart_path(),
        format!("[Desktop Entry]\nType=Application\nName=Phoenix Stereo watcher\nComment=Notifies when the stereo patch is lost or broken\nExec=\"{}\" watch\nTerminal=false\nX-GNOME-Autostart-enabled=true\n", dst_exe.display()),
    )?;
    let link = bin_link_path();
    match std::fs::symlink_metadata(&link) {
        Ok(m) if !m.file_type().is_symlink() => eprintln!("warning: {} exists and is not a symlink; left alone", link.display()),
        _ => {
            let _ = std::fs::create_dir_all(link.parent().unwrap());
            let _ = std::fs::remove_file(&link);
            match std::os::unix::fs::symlink(&dst_exe, &link) {
                Ok(()) => println!("  - command: {} (needs ~/.local/bin in PATH)", link.display()),
                Err(e) => eprintln!("warning: could not link {}: {e}", link.display()),
            }
        }
    }
    for inst in paths::find_installs() {
        match wrapper::wrap(&inst.launcher, &dst_hook) {
            Ok(_) => println!("  - wrapped {}", inst.launcher.display()),
            Err(e) => eprintln!("warning: could not wrap {}: {e}", inst.launcher.display()),
        }
    }
    let _ = Command::new("update-desktop-database").arg(desktop_path().parent().unwrap()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = Command::new(&dst_exe).arg("watch").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn();
    println!("Installed.");
    println!("  - Every start of Discord Phoenix is now patched (menu, autostart, links, relaunch after an update).");
    println!("    If it is already running, restart it once: `phoenix-stereo launch --restart`.");
    println!("  - A background watcher (autostarts with your session) shows a notification if the patch is lost,");
    println!("    e.g. Discord started the normal way, or an update broke compatibility. `phoenix-stereo check` tells you on demand.");
    Ok(true)
}

fn cmd_uninstall() -> Result<bool, String> {
    if let Some(pid) = std::fs::read_to_string(watch_pidfile()).ok().and_then(|t| t.trim().parse::<u32>().ok()) {
        if std::fs::read_to_string(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.contains("phoenix-stereo")) {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
    }
    let _ = std::fs::remove_file(watch_pidfile());
    for inst in paths::find_installs() {
        if let Ok(true) = wrapper::unwrap(&inst.launcher) {
            println!("restored {}", inst.launcher.display());
        }
    }
    if std::fs::read_link(bin_link_path()).is_ok_and(|t| t == install_dir().join("phoenix-stereo")) {
        let _ = std::fs::remove_file(bin_link_path());
    }
    let _ = std::fs::remove_file(desktop_path());
    let _ = std::fs::remove_file(autostart_path());
    let _ = std::fs::remove_dir_all(install_dir());
    println!("Removed the menu entry, watcher and {} (config and logs kept)", install_dir().display());
    Ok(true)
}
