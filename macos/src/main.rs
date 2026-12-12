//! `phoenix-stereo-macos`: builds a stereo-patched, locally re-signed copy of the official
//! Discord Phoenix app. The installed app is never modified.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use phoenix_stereo_macos::patches::ORIGINAL_SHA256;
use phoenix_stereo_macos::{State, apply, state};

const LIB: &str = "Contents/Frameworks/libdiscord_media_core.dylib";

const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.security.device.audio-input</key>
	<true/>
	<key>com.apple.security.network.client</key>
	<true/>
</dict>
</plist>
"#;

const USAGE: &str = "\
phoenix-stereo-macos <command>

  verify <libdiscord_media_core.dylib>
        report whether the library is original, patched, or an unsupported build (touches nothing)
  patch --app <Discord.app> --out <dir> [--identity <codesign identity>]
        copy the app to <dir>/Discord.app, apply the stereo patches and re-sign the copy
        (default identity: the first \"Apple Development\" certificate in your keychain)
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let r = match args.first().map(String::as_str) {
        Some("verify") => match rest.as_slice() {
            [lib] => cmd_verify(Path::new(lib)),
            _ => Err("usage: phoenix-stereo-macos verify <dylib>".into()),
        },
        Some("patch") => cmd_patch(&rest),
        _ => {
            print!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

fn opt<'a>(args: &[&'a str], name: &str) -> Option<&'a str> {
    args.iter().position(|a| *a == name).and_then(|i| args.get(i + 1).copied())
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// SHA-256 via the system `shasum`. Informational only: the byte check in `state` is what gates patching.
fn sha256_of(path: &Path) -> Option<String> {
    let out = Command::new("shasum").args(["-a", "256"]).arg(path).output().ok().filter(|o| o.status.success())?;
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().map(str::to_owned)
}

/// Warns (never blocks) when the library is not byte-identical to the build the table was made from.
fn hash_note(lib: &Path) {
    match sha256_of(lib) {
        Some(h) if h == ORIGINAL_SHA256 => println!("sha256: matches the reference build"),
        Some(h) if state(&read(lib).unwrap_or_default()) == Ok(State::Patched) => println!("sha256: {h} (patched file; the reference hash is for the original)"),
        Some(h) => println!("note: sha256 {h} differs from the reference {ORIGINAL_SHA256}, but every patch site matched"),
        None => {}
    }
}

fn cmd_verify(lib: &Path) -> Result<(), String> {
    let r = verify_state(lib);
    hash_note(lib);
    r
}

fn verify_state(lib: &Path) -> Result<(), String> {
    match state(&read(lib)?)? {
        State::Original => println!("original: every patch site matches this build"),
        State::Patched => println!("patched: every patch site holds the stereo bytes"),
    }
    Ok(())
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let out = cmd.output().map_err(|e| format!("{:?}: {e}", cmd.get_program()))?;
    if !out.status.success() {
        return Err(format!("{:?} failed: {}", cmd.get_program(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn default_identity() -> Result<String, String> {
    let out = run(Command::new("security").args(["find-identity", "-v", "-p", "codesigning"]))?;
    out.lines()
        .find(|l| l.contains("Apple Development:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .map(str::to_owned)
        .ok_or_else(|| "no \"Apple Development\" code-signing identity found; create one in Xcode or pass --identity".into())
}

fn sign(identity: &str, target: &Path, entitlements: Option<&Path>) -> Result<(), String> {
    let mut c = Command::new("codesign");
    c.args(["-f", "-s", identity, "-o", "runtime", "--timestamp=none"]);
    if let Some(e) = entitlements {
        c.arg("--entitlements").arg(e);
    }
    run(c.arg(target)).map(drop)
}

fn cmd_patch(args: &[&str]) -> Result<(), String> {
    let app = PathBuf::from(opt(args, "--app").ok_or("missing --app <Discord.app>")?);
    let out = PathBuf::from(opt(args, "--out").ok_or("missing --out <dir>")?);
    let src_lib = app.join(LIB);
    match state(&read(&src_lib)?)? {
        State::Original => {}
        State::Patched => return Err(format!("{} is already patched", src_lib.display())),
    }
    hash_note(&src_lib);
    let identity = match opt(args, "--identity") {
        Some(i) => i.to_owned(),
        None => default_identity()?,
    };
    let copy = out.join("Discord.app");
    if copy.exists() {
        return Err(format!("{} already exists", copy.display()));
    }
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("Copying {} ...", app.display());
    run(Command::new("ditto").arg(&app).arg(&copy))?;

    let lib = copy.join(LIB);
    let mut img = read(&lib)?;
    apply(&mut img)?;
    std::fs::write(&lib, &img).map_err(|e| format!("{}: {e}", lib.display()))?;

    let plist = out.join("audio.plist");
    std::fs::write(&plist, ENTITLEMENTS).map_err(|e| format!("{}: {e}", plist.display()))?;
    println!("Signing with {identity} ...");
    sign(&identity, &lib, None)?;
    sign(&identity, &copy, Some(&plist))?;
    run(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&copy))?;
    println!("Done: {}", copy.display());
    println!("Close the official Discord (Cmd+Q), then start the copy:");
    println!("  open -n \"{}\" --args --multi-instance", copy.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_matches_the_known_digest_of_abc() {
        if Command::new("shasum").arg("--version").output().is_err() {
            return; // no shasum on this machine (macOS and most Linux have it)
        }
        let p = std::env::temp_dir().join(format!("phx-sha-{}", std::process::id()));
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256_of(&p).as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        std::fs::remove_file(p).unwrap();
        assert_eq!(sha256_of(Path::new("/nonexistent/phx")), None);
    }
}
