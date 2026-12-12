//! Local mic-test round trip. No injection or changes to Discord or system defaults.
use std::f64::consts::TAU;
use std::io::{self, Read, Write};
use std::process::{Command, ExitCode, Stdio};

const RATE: usize = 48000;
// AVFoundation can skip buffers. Restore their timing with silence in ffmpeg
// and use short windows with an integer number of cycles for both tones.
const BLOCK: usize = 512;
const HZ: [f64; 2] = [750., 1500.];

// One second per side, separated by silence. Fade edges to avoid clicks.
fn stimulus() -> Vec<u8> {
    let mut pcm = Vec::with_capacity(RATE * 12);
    for side in 0..2 {
        for i in 0..RATE {
            let fade = i.min(RATE - 1 - i).min(480) as f64 / 480.;
            let sample = (6000. * fade * (TAU * HZ[side] * i as f64 / RATE as f64).sin()) as i16;
            let mut frame = [0; 4];
            frame[2 * side..2 * side + 2].copy_from_slice(&sample.to_le_bytes());
            pcm.extend(frame);
        }
        pcm.resize(pcm.len() + RATE * 2, 0);
    }
    pcm
}

#[derive(Default)]
struct Meter {
    // Keep six strongest windows per tone/channel to reject isolated transients.
    strongest: [[[f64; 6]; 2]; 2],
}

impl Meter {
    fn block(&mut self, data: &[u8]) {
        for (row, hz) in self.strongest.iter_mut().zip(HZ) {
            let coeff = 2. * (TAU * hz / RATE as f64).cos();
            for (ch, peak) in row.iter_mut().enumerate() {
                let (mut a, mut b) = (0., 0.);
                for frame in data.chunks_exact(8) {
                    let x = f32::from_le_bytes(frame[ch * 4..ch * 4 + 4].try_into().unwrap());
                    (a, b) = (x as f64 + coeff * a - b, a);
                }
                let amplitude = (a * a + b * b - coeff * a * b).sqrt() * 2. / BLOCK as f64;
                if amplitude > peak[0] {
                    peak[0] = amplitude;
                    peak.sort_unstable_by(f64::total_cmp);
                }
            }
        }
    }

    fn levels(&self) -> [[f64; 2]; 2] {
        self.strongest.map(|row| row.map(|windows| windows[0]))
    }

    fn verdict(&self) -> &'static str {
        let levels @ [[ll, lr], [rl, rr]] = self.levels();
        if ll.max(lr) < 0.001 || rl.max(rr) < 0.001 {
            "INCONCLUSIVE: missing tone or silence"
        } else if ll > 10. * lr && rr > 10. * rl {
            "STEREO"
        } else if lr > 10. * ll && rl > 10. * rr {
            "SWAPPED"
        } else if levels
            .iter()
            .all(|[l, r]| l.min(*r) >= 0.89 * l.max(*r))
        {
            "NO SEPARATION: both tones at similar levels on L/R"
        } else {
            "PARTIAL: leakage or missing return channel"
        }
    }
}

fn play(device: &str) -> io::Result<()> {
    let mut player = Command::new("mpv")
        .args([
            "--no-config",
            "--no-video",
            "--really-quiet",
            "--ao=coreaudio",
            "--audio-channels=stereo",
            "--demuxer=rawaudio",
            "--demuxer-rawaudio-format=s16le",
            "--demuxer-rawaudio-channels=stereo",
            "--demuxer-rawaudio-rate=48000",
        ])
        .arg(format!("--audio-device={device}"))
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()?;
    let written = player.stdin.take().unwrap().write_all(&stimulus());
    if !player.wait()?.success() {
        return Err(io::Error::other("mpv failed"));
    }
    written
}

fn run() -> io::Result<ExitCode> {
    let input = match std::env::args().nth(1).as_deref() {
        Some("baseline") => ":Patch Cable 1",
        Some("return") => ":Patch Cable 2",
        _ => return Err(io::Error::other("usage: macos-stereo baseline|return")),
    };
    let devices = Command::new("mpv")
        .args(["--no-config", "--ao=coreaudio", "--audio-device=help"])
        .output()?;
    let listing = String::from_utf8_lossy(&devices.stdout);
    let device = listing
        .lines()
        .find_map(|line| {
            let uid = line
                .trim()
                .strip_prefix('\'')?
                .strip_suffix("' (Patch Cable 1)")?;
            uid.starts_with("coreaudio/PatchCable-").then_some(uid)
        })
        .ok_or_else(|| io::Error::other("Patch Cable 1 not found; refusing default output"))?;
    let mut capture = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "avfoundation",
            "-i",
            input,
            "-t",
            "6",
            "-af",
            "aresample=48000:async=1:min_hard_comp=0.001",
            "-ac",
            "2",
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stream = capture.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut meter = Meter::default();
        let mut buf = [0; BLOCK * 8];
        let mut blocks = 0;
        while stream.read_exact(&mut buf).is_ok() {
            if blocks == 0 && tx.send(None).is_err() {
                return;
            }
            meter.block(&buf);
            blocks += 1;
        }
        let _ = tx.send(Some((meter, blocks)));
    });
    let receive = || {
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(io::Error::other)
    };
    let result = (|| {
        if receive()?.is_some() {
            return Err(io::Error::other("no input from Patch Cable"));
        }
        play(device)?;
        receive()?.ok_or_else(|| io::Error::other("missing measurement"))
    })();
    if result.is_err() {
        let _ = capture.kill();
    }
    let status = capture.wait()?;
    let (meter, blocks) = result?;
    if !status.success() || blocks * BLOCK < 5 * RATE {
        return Err(io::Error::other("incomplete capture"));
    }
    for (hz, [l, r]) in HZ.into_iter().zip(meter.levels()) {
        println!(
            "{hz} Hz: L {:.1} dBFS, R {:.1} dBFS",
            20. * l.log10(),
            20. * r.log10()
        );
    }
    println!("{}", meter.verdict());
    Ok(if meter.verdict() == "STEREO" {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> io::Result<ExitCode> {
    run()
}

#[test]
fn distinguishes_routing_from_silence_and_dual_mono() {
    for (map, expected) in [
        ([0, 1], "STEREO"),
        ([1, 0], "SWAPPED"),
        ([2, 2], "NO SEPARATION"),
        ([0, 0], "INCONCLUSIVE"),
    ] {
        let mut meter = Meter::default();
        for block in stimulus().chunks_exact(BLOCK * 4) {
            let mut data = Vec::with_capacity(BLOCK * 8);
            for frame in block.chunks_exact(4) {
                let l = i16::from_le_bytes([frame[0], frame[1]]) as f32 / 32768.;
                let r = i16::from_le_bytes([frame[2], frame[3]]) as f32 / 32768.;
                for ch in map {
                    data.extend([l, r, (l + r) / 2.][ch].to_le_bytes());
                }
            }
            meter.block(&data);
        }
        assert_eq!(meter.verdict().split(':').next().unwrap(), expected);
    }
}
