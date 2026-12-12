//! Phoenix Stereo for Linux: `LD_PRELOAD` hook for Discord Phoenix's media engine.
//!
//! Loaded into every process of the Phoenix tree via `LD_PRELOAD`, it does nothing except in
//! the process that maps `libdiscord_media_core.so` (`discord_media`, or `discord-phoenix` for
//! in-process media). There it resolves 8 sites structurally (see `phoenix-stereo-linux-core`),
//! and installs inline hooks only if **all** of them resolve and every prologue is relocatable:
//!   1. `OpusEncoder::new`                 -> 2 channels + OPUS_APPLICATION_AUDIO
//!   2. `opus_encoder_create`              -> applies the Opus CTLs to stereo 48 kHz encoders
//!   3. `opus_encoder_ctl`                 -> prevents runtime downgrades of those CTLs
//!   4. `opus_encode_float`                -> live CTL re-apply, dB booster + soft limiter, meters
//!   5. `Conn::set_codecs`                 -> `selection.stereo_send = true` (+0x58)
//!   6. `VoiceProcessingStage::configure`  -> `multi_channel_capture = true` (+0x67b)
//!   7. `AudioProcessing::process_capture` -> keeps L/R if the APM/Krisp collapses them
//!   8. capture-format consumer            -> `capture_format.channels` 1 -> 2 (+0x73c)
//! Config: `~/.config/phoenix-stereo/phoenix_stereo.ini` (polled, edits apply live).
//! Log/status: `~/.local/state/phoenix-stereo/`.

mod inline;
mod sys;

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::ffi::CStr;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use phoenix_stereo_linux_core::image::Image;
use phoenix_stereo_linux_core::paths;
use phoenix_stereo_linux_core::resolve::{self, Resolved};
use phoenix_stereo_shared::{calc_stolen_len, opus, StereoConfig};

// ---------------------------------------------------------------------------
// Lock-free hot audio config (no locks on real-time audio threads)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct HotConfig {
    enabled: bool,
    cbr: bool,
    force_celt: bool,
    music_signal: bool,
    fullband: bool,
    disable_dtx: bool,
    apm_stereo_guard: bool,
    verbose_stats: bool,
    complexity: u8,
    lsb_depth: u8,
}

impl HotConfig {
    fn pack(cfg: &StereoConfig) -> u64 {
        let mut bits = 0u64;
        for (i, f) in [cfg.enabled, cfg.cbr, cfg.force_celt, cfg.music_signal, cfg.fullband, cfg.disable_dtx, cfg.apm_stereo_guard, cfg.verbose_stats]
            .into_iter()
            .enumerate()
        {
            bits |= (f as u64) << i;
        }
        bits | ((cfg.complexity.min(10) as u64) << 8) | ((cfg.lsb_depth.clamp(8, 24) as u64) << 16)
    }

    #[inline]
    fn load() -> Self {
        let b = HOT_CFG.load(Ordering::Relaxed);
        let f = |i: u32| b & (1 << i) != 0;
        Self {
            enabled: f(0),
            cbr: f(1),
            force_celt: f(2),
            music_signal: f(3),
            fullband: f(4),
            disable_dtx: f(5),
            apm_stereo_guard: f(6),
            verbose_stats: f(7),
            complexity: ((b >> 8) & 0xFF) as u8,
            lsb_depth: ((b >> 16) & 0xFF) as u8,
        }
    }
}

static HOT_CFG: AtomicU64 = AtomicU64::new(0x0018_0A7F);
static GAIN_MULT_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f32
static LAST_APPLIED_GAIN_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000);
static CONFIG_GEN: AtomicU64 = AtomicU64::new(1);
static LAST_APPLIED_GEN: AtomicU64 = AtomicU64::new(0);
static ENCODER_EPOCH: AtomicU64 = AtomicU64::new(0);
static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);

static ORIG_CONN_SET_CODECS: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPUS_ENCODER_NEW: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPUS_ENCODER_CREATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPUS_ENCODER_CTL: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPUS_ENCODE_FLOAT: AtomicUsize = AtomicUsize::new(0);
static ORIG_VOICE_PROC_CONFIGURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_APM_PROCESS_CAPTURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CAPTURE_CONSUMER: AtomicUsize = AtomicUsize::new(0);

static APM_FRAME_COUNTER: AtomicU64 = AtomicU64::new(0);
static APM_RESTORED_COUNT: AtomicU64 = AtomicU64::new(0);
static OPUS_FRAME_COUNTER: AtomicU64 = AtomicU64::new(0);

// Live telemetry published to the status file.
static LAST_ENCODE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_PEAK_L: AtomicU32 = AtomicU32::new(0);
static LAST_PEAK_R: AtomicU32 = AtomicU32::new(0);
static LAST_CAPTURE_CH: AtomicU32 = AtomicU32::new(0);
static LAST_FRAME_BYTES: AtomicU32 = AtomicU32::new(0);
static LAST_TOC: AtomicU32 = AtomicU32::new(0);
static LAST_TRUE_STEREO: AtomicBool = AtomicBool::new(true);
static CAPTURE_SR_OFF: AtomicUsize = AtomicUsize::new(resolve::CAPTURE_SR_OFF);
static CAPTURE_CH_OFF: AtomicUsize = AtomicUsize::new(resolve::CAPTURE_CH_OFF);

#[inline]
fn now_ms() -> u64 {
    static T0: LazyLock<Instant> = LazyLock::new(Instant::now);
    T0.elapsed().as_millis() as u64 + 1
}

#[inline]
fn db_to_linear(db: i16) -> f32 {
    if db == 0 { 1.0 } else { 10.0f32.powf(db as f32 / 20.0) }
}

#[inline]
fn soft_limit(v: f32) -> (f32, bool) {
    let a = v.abs();
    if a <= 0.985 {
        (v, false)
    } else {
        (v.signum() * (0.985 + 0.015 * ((a - 0.985) / 0.015).tanh()), true)
    }
}

// Lock-free tracker of stereo OpusEncoder* so CTL overrides never touch other (mono) encoders.
const MAX_TRACKED_ENCODERS: usize = 64;
static STEREO_ENCODERS: [AtomicUsize; MAX_TRACKED_ENCODERS] = [const { AtomicUsize::new(0) }; MAX_TRACKED_ENCODERS];
static STEREO_ENCODER_NEXT: AtomicUsize = AtomicUsize::new(0);

fn track_stereo_encoder(st: *mut c_void) {
    let addr = st as usize;
    if addr == 0 || STEREO_ENCODERS.iter().any(|s| s.load(Ordering::Relaxed) == addr) {
        return;
    }
    let idx = STEREO_ENCODER_NEXT.fetch_add(1, Ordering::Relaxed) % MAX_TRACKED_ENCODERS;
    STEREO_ENCODERS[idx].store(addr, Ordering::Release);
}

fn is_tracked_stereo_encoder(st: *mut c_void) -> bool {
    let addr = st as usize;
    addr != 0 && STEREO_ENCODERS.iter().any(|s| s.load(Ordering::Acquire) == addr)
}

// ---------------------------------------------------------------------------
// Logging, config persistence, status file
// ---------------------------------------------------------------------------

static LOG_LOCK: Mutex<()> = Mutex::new(());
/// Why the hooks are not active (empty once they are); published in the status file.
static ERROR: Mutex<String> = Mutex::new(String::new());

fn set_error(msg: &str) {
    if let Ok(mut e) = ERROR.lock() {
        *e = msg.to_string();
    }
}
static CONFIG_CACHE: OnceLock<Mutex<StereoConfig>> = OnceLock::new();
static LAST_INI_MTIME: Mutex<Option<SystemTime>> = Mutex::new(None);
const MAX_LOG_BYTES: u64 = 512 * 1024;

fn log_line(msg: &str) {
    let Ok(_g) = LOG_LOCK.lock() else { return };
    let path = paths::log_path();
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = std::fs::write(&path, b"");
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{secs}][pid={}] {msg}", unsafe { sys::getpid() });
    }
}

fn publish_hot_config(cfg: &StereoConfig) {
    HOT_CFG.store(HotConfig::pack(cfg), Ordering::Release);
    GAIN_MULT_BITS.store(db_to_linear(cfg.gain_db).to_bits(), Ordering::Release);
}

fn get_config() -> StereoConfig {
    CONFIG_CACHE.get().and_then(|l| l.lock().ok().map(|g| g.clone())).unwrap_or_default()
}

/// Re-reads the INI when its mtime changed (or `force`); bumps `CONFIG_GEN` when a CTL-relevant
/// setting changed so encoders pick it up mid-call. A missing INI means defaults.
fn reload_config(force: bool) -> StereoConfig {
    let path = paths::ini_path();
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    if !force && LAST_INI_MTIME.lock().map(|g| *g == mtime).unwrap_or(false) {
        return get_config();
    }
    let cfg = std::fs::read_to_string(&path).map(|t| StereoConfig::from_ini(&t)).unwrap_or_default();
    if let Ok(mut g) = LAST_INI_MTIME.lock() {
        *g = mtime;
    }
    publish_hot_config(&cfg);
    let lock = CONFIG_CACHE.get_or_init(|| Mutex::new(cfg.clone()));
    if let Ok(mut g) = lock.lock() {
        if *g != cfg {
            *g = cfg.clone();
            CONFIG_GEN.fetch_add(1, Ordering::Release);
            log_line(&format!(
                "config: enabled={} gain={:+}dB cbr={} celt={} music={} fullband={} dtx_off={} c={} lsb={} apm_guard={}",
                cfg.enabled, cfg.gain_db, cfg.cbr, cfg.force_celt, cfg.music_signal, cfg.fullband, cfg.disable_dtx, cfg.complexity, cfg.lsb_depth, cfg.apm_stereo_guard
            ));
        }
    }
    cfg
}

fn write_status() {
    let age = now_ms().saturating_sub(LAST_ENCODE_MS.load(Ordering::Acquire));
    let active = LAST_ENCODE_MS.load(Ordering::Acquire) != 0 && age < 1200;
    let cfg = get_config();
    let toc = LAST_TOC.load(Ordering::Relaxed);
    let s = format!(
        "pid={}\nerror={}\nhooks_active={}\nhooks_total={}\nenabled={}\ngain_db={}\nencoding={}\ntrue_stereo={}\ncapture_channels={}\nopus_toc_stereo={}\nframe_bytes={}\npeak_l={:.4}\npeak_r={:.4}\napm_restored={}\nencoder_epoch={}\n",
        unsafe { sys::getpid() },
        ERROR.lock().map(|e| e.replace('\n', " ")).unwrap_or_default(),
        HOOKS_ACTIVE.load(Ordering::Relaxed),
        8,
        cfg.enabled,
        cfg.gain_db,
        active,
        LAST_TRUE_STEREO.load(Ordering::Relaxed),
        LAST_CAPTURE_CH.load(Ordering::Relaxed),
        toc & 0x04 != 0,
        LAST_FRAME_BYTES.load(Ordering::Relaxed),
        f32::from_bits(LAST_PEAK_L.load(Ordering::Relaxed)),
        f32::from_bits(LAST_PEAK_R.load(Ordering::Relaxed)),
        APM_RESTORED_COUNT.load(Ordering::Relaxed),
        ENCODER_EPOCH.load(Ordering::Relaxed),
    );
    let (path, tmp) = (paths::status_path(), paths::state_dir().join("status.tmp"));
    if std::fs::write(&tmp, s).is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

// ---------------------------------------------------------------------------
// Function pointer types (SysV; ambiguous-width params are forwarded as full registers)
// ---------------------------------------------------------------------------

type FnConnSetCodecs = unsafe extern "C" fn(conn: *mut u8, selection: *mut u8, a3: usize, a4: usize, a5: usize) -> usize;
type FnOpusEncoderNew = unsafe extern "C" fn(out: *mut u8, pt: usize, stereo_enum: usize, cfg: *const u8) -> *mut u8;
type FnOpusEncoderCreate = unsafe extern "C" fn(fs: i32, channels: i32, application: i32, error: *mut i32) -> *mut c_void;
type FnOpusEncoderCtl = unsafe extern "C" fn(st: *mut c_void, request: i32, arg1: usize, arg2: usize) -> i32;
type FnOpusEncodeFloat = unsafe extern "C" fn(st: *mut c_void, pcm: *const f32, frame_size: i32, data: *mut u8, max_data_bytes: i32) -> i32;
type FnVoiceProcConfigure = unsafe extern "C" fn(out: *mut u8, stage: *mut u8, capture_channels: usize, sample_rate_enum: usize) -> *mut u8;
type FnApmProcessCapture = unsafe extern "C" fn(out: *mut u8, apm: *mut u8, samples_ptr: *mut f32, samples_len: usize, meta: *const u8) -> *mut u8;
type FnCaptureConsumer = unsafe extern "C" fn(this: *mut u8) -> usize;

macro_rules! orig {
    ($slot:expr, $ty:ty) => {
        core::mem::transmute::<usize, $ty>($slot.load(Ordering::Acquire))
    };
}

// ---------------------------------------------------------------------------
// Shared Opus CTL applier (encoder creation and live mid-call)
// ---------------------------------------------------------------------------

unsafe fn apply_opus_ctls(ctl: FnOpusEncoderCtl, st: *mut c_void, cfg: &HotConfig) -> String {
    let on = cfg.enabled;
    let r_ch = unsafe { ctl(st, opus::OPUS_SET_FORCE_CHANNELS, if on { 2 } else { opus::OPUS_AUTO }, 0) };
    let br = if on { opus::FIXED_BITRATE_BPS as usize } else { 64_000 };
    let r_br = unsafe { ctl(st, opus::OPUS_SET_BITRATE, br, 0) };
    let vbr = if on && cfg.cbr { 0 } else { 1 };
    let r_vbr = unsafe { ctl(st, opus::OPUS_SET_VBR, vbr, 0) };
    let mode = if on && cfg.force_celt { opus::MODE_CELT_ONLY } else { opus::OPUS_AUTO };
    let r_mode = unsafe { ctl(st, opus::OPUS_SET_FORCE_MODE, mode, 0) };
    let sig = if on && cfg.music_signal { opus::OPUS_SIGNAL_MUSIC } else { opus::OPUS_AUTO };
    let r_sig = unsafe { ctl(st, opus::OPUS_SET_SIGNAL, sig, 0) };
    let bw = if on && cfg.fullband { opus::OPUS_BANDWIDTH_FULLBAND } else { opus::OPUS_AUTO };
    let r_bw1 = unsafe { ctl(st, opus::OPUS_SET_MAX_BANDWIDTH, bw, 0) };
    let r_bw2 = unsafe { ctl(st, opus::OPUS_SET_BANDWIDTH, bw, 0) };
    let dtx = if on && cfg.disable_dtx { 0 } else { 1 };
    let r_dtx = unsafe { ctl(st, opus::OPUS_SET_DTX, dtx, 0) };
    let comp = cfg.complexity.min(10) as usize;
    let r_comp = unsafe { ctl(st, opus::OPUS_SET_COMPLEXITY, comp, 0) };
    let lsb = cfg.lsb_depth.clamp(8, 24) as usize;
    let r_lsb = unsafe { ctl(st, opus::OPUS_SET_LSB_DEPTH, lsb, 0) };
    let _ = unsafe { ctl(st, opus::OPUS_SET_INBAND_FEC, if on && cfg.force_celt { 0 } else { 1 }, 0) };
    format!(
        "force_ch={r_ch} bitrate={br}({r_br}) vbr={vbr}({r_vbr}) mode={mode}({r_mode}) sig={sig}({r_sig}) bw={bw}({r_bw1},{r_bw2}) dtx={dtx}({r_dtx}) comp={comp}({r_comp}) lsb={lsb}({r_lsb})"
    )
}

// ---------------------------------------------------------------------------
// Detours
// ---------------------------------------------------------------------------

unsafe extern "C" fn detour_conn_set_codecs(conn: *mut u8, selection: *mut u8, a3: usize, a4: usize, a5: usize) -> usize {
    let cfg = reload_config(false);
    ENCODER_EPOCH.fetch_add(1, Ordering::Release);
    if cfg.enabled && !selection.is_null() {
        // `CodecSelection.stereo_send: bool` at +0x58.
        let p = unsafe { selection.add(0x58) };
        let prev = unsafe { *p };
        if prev != 1 {
            unsafe { *p = 1 };
            log_line(&format!("Conn::set_codecs: forced stereo_send {prev} -> 1"));
        }
    }
    unsafe { orig!(ORIG_CONN_SET_CODECS, FnConnSetCodecs)(conn, selection, a3, a4, a5) }
}

unsafe extern "C" fn detour_opus_encoder_new(out: *mut u8, pt: usize, stereo_enum: usize, cfg_ptr: *const u8) -> *mut u8 {
    let cfg = reload_config(false);
    let effective = if cfg.enabled { 1 } else { stereo_enum };
    log_line(&format!(
        "OpusEncoder::new: pt={} stereo_enum={} -> {} ({})",
        pt & 0xff,
        stereo_enum & 0xff,
        effective & 0xff,
        if effective & 0xff == 1 { "2ch AUDIO" } else { "1ch VOIP" }
    ));
    unsafe { orig!(ORIG_OPUS_ENCODER_NEW, FnOpusEncoderNew)(out, pt, effective, cfg_ptr) }
}

unsafe extern "C" fn detour_opus_encoder_create(fs: i32, channels: i32, application: i32, error: *mut i32) -> *mut c_void {
    let _ = reload_config(false);
    let hot = HotConfig::load();
    let st = unsafe { orig!(ORIG_OPUS_ENCODER_CREATE, FnOpusEncoderCreate)(fs, channels, application, error) };
    if st.is_null() {
        return st;
    }
    ENCODER_EPOCH.fetch_add(1, Ordering::Release);
    if hot.enabled && channels == 2 && fs == 48_000 {
        track_stereo_encoder(st);
        LAST_APPLIED_GEN.store(CONFIG_GEN.load(Ordering::Acquire), Ordering::Release);
        let applied = unsafe { apply_opus_ctls(orig!(ORIG_OPUS_ENCODER_CTL, FnOpusEncoderCtl), st, &hot) };
        log_line(&format!("opus_encoder_create: st={st:?} fs={fs} ch={channels} app={application} -> {applied}"));
    } else {
        log_line(&format!("opus_encoder_create (passthrough): st={st:?} fs={fs} ch={channels} app={application}"));
    }
    st
}

unsafe extern "C" fn detour_opus_encoder_ctl(st: *mut c_void, request: i32, mut arg1: usize, arg2: usize) -> i32 {
    let hot = HotConfig::load();
    if hot.enabled && is_tracked_stereo_encoder(st) {
        match request {
            opus::OPUS_SET_BITRATE => arg1 = opus::FIXED_BITRATE_BPS as usize,
            opus::OPUS_SET_VBR if hot.cbr => arg1 = 0,
            opus::OPUS_SET_DTX if hot.disable_dtx => arg1 = 0,
            opus::OPUS_SET_FORCE_CHANNELS => arg1 = 2,
            opus::OPUS_SET_FORCE_MODE if hot.force_celt => arg1 = opus::MODE_CELT_ONLY,
            opus::OPUS_SET_SIGNAL if hot.music_signal => arg1 = opus::OPUS_SIGNAL_MUSIC,
            opus::OPUS_SET_MAX_BANDWIDTH | opus::OPUS_SET_BANDWIDTH if hot.fullband => arg1 = opus::OPUS_BANDWIDTH_FULLBAND,
            opus::OPUS_SET_COMPLEXITY => arg1 = hot.complexity.min(10) as usize,
            opus::OPUS_SET_LSB_DEPTH => arg1 = hot.lsb_depth.clamp(8, 24) as usize,
            _ => {}
        }
    }
    unsafe { orig!(ORIG_OPUS_ENCODER_CTL, FnOpusEncoderCtl)(st, request, arg1, arg2) }
}

unsafe extern "C" fn detour_voice_processing_configure(out: *mut u8, stage: *mut u8, capture_channels: usize, sample_rate_enum: usize) -> *mut u8 {
    let cfg = reload_config(false);
    if cfg.enabled && !stage.is_null() && capture_channels >= 2 {
        // `multi_channel_capture` (+0x67b) on, `collapse_mono` (+0x67e) off.
        let (mc, collapse) = unsafe { (stage.add(0x67b), stage.add(0x67e)) };
        let (prev_mc, prev_collapse) = unsafe { (*mc, *collapse) };
        if prev_mc == 0 || prev_collapse != 0 {
            unsafe {
                *mc = 1;
                *collapse = 0;
            }
            log_line(&format!("VoiceProcessingStage::configure: ch={capture_channels} forced multi_channel_capture=1 collapse_mono=0 (was {prev_mc}/{prev_collapse})"));
        }
    }
    unsafe { orig!(ORIG_VOICE_PROC_CONFIGURE, FnVoiceProcConfigure)(out, stage, capture_channels, sample_rate_enum) }
}

/// Capture format lives in the media manager: sample_rate u32 @ +0x738, channels u16 @ +0x73c.
unsafe fn force_capture_stereo_format(this: *mut u8) {
    if this.is_null() || !HotConfig::load().enabled {
        return;
    }
    let (sr_off, ch_off) = (CAPTURE_SR_OFF.load(Ordering::Relaxed), CAPTURE_CH_OFF.load(Ordering::Relaxed));
    let sr = unsafe { *(this.add(sr_off) as *const u32) };
    let ch_ptr = unsafe { this.add(ch_off) as *mut u16 };
    let prev = unsafe { *ch_ptr };
    if (8_000..=192_000).contains(&sr) && prev == 1 {
        unsafe { *ch_ptr = 2 };
        LAST_CAPTURE_CH.store(2, Ordering::Relaxed);
        log_line(&format!("capture format: forced channels 1 -> 2 (sr={sr} Hz, off=+{ch_off:#x})"));
    } else {
        LAST_CAPTURE_CH.store(prev as u32, Ordering::Relaxed);
    }
}

unsafe extern "C" fn detour_capture_consumer(this: *mut u8) -> usize {
    unsafe { force_capture_stereo_format(this) };
    unsafe { orig!(ORIG_CAPTURE_CONSUMER, FnCaptureConsumer)(this) }
}

/// `(peak_l, peak_r, peak_|l-r|)` over interleaved stereo.
#[inline]
fn stereo_metrics(interleaved: &[f32]) -> (f32, f32, f32) {
    let (mut pl, mut pr, mut pd) = (0.0f32, 0.0f32, 0.0f32);
    for c in interleaved.chunks_exact(2) {
        pl = pl.max(c[0].abs());
        pr = pr.max(c[1].abs());
        pd = pd.max((c[0] - c[1]).abs());
    }
    (pl, pr, pd)
}

unsafe extern "C" fn detour_apm_process_capture(out: *mut u8, apm: *mut u8, samples_ptr: *mut f32, samples_len: usize, meta: *const u8) -> *mut u8 {
    let orig = unsafe { orig!(ORIG_APM_PROCESS_CAPTURE, FnApmProcessCapture) };
    let hot = HotConfig::load();
    if !hot.enabled || apm.is_null() || samples_ptr.is_null() {
        return unsafe { orig(out, apm, samples_ptr, samples_len, meta) };
    }

    let capture_ch = unsafe { *(apm.add(0x488) as *const usize) };
    // 10 ms @ 48 kHz stereo = 960 floats, 20 ms = 1920.
    let is_stereo_buf = samples_len == 960 || samples_len == 1920;
    let effective_ch = if is_stereo_buf { 2 } else { capture_ch as u32 };
    LAST_CAPTURE_CH.store(effective_ch, Ordering::Relaxed);

    let frame_idx = APM_FRAME_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut raw_stereo = [0.0f32; 1920];
    let guard = hot.apm_stereo_guard && is_stereo_buf;
    let mut in_m = (0.0f32, 0.0f32, 0.0f32);
    if guard {
        raw_stereo[..samples_len].copy_from_slice(unsafe { core::slice::from_raw_parts(samples_ptr, samples_len) });
        in_m = stereo_metrics(&raw_stereo[..samples_len]);
    }

    let ret = unsafe { orig(out, apm, samples_ptr, samples_len, meta) };

    let mut out_m = (0.0f32, 0.0f32, 0.0f32);
    let mut restored = false;
    if guard {
        let out_slice = unsafe { core::slice::from_raw_parts_mut(samples_ptr, samples_len) };
        out_m = stereo_metrics(out_slice);
        // Real L/R separation in, dual-mono (but audible) out: put the raw stereo PCM back.
        if in_m.2 > 1e-5 && out_m.2 < in_m.2 * 0.05 && (out_m.0 > 1e-5 || out_m.1 > 1e-5) {
            out_slice.copy_from_slice(&raw_stereo[..samples_len]);
            restored = true;
            APM_RESTORED_COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }

    if (frame_idx == 0 && effective_ch != 2) || (hot.verbose_stats && frame_idx % 300 == 0) {
        log_line(&format!(
            "APM [frame={frame_idx}]: capture_ch={capture_ch} len={samples_len} | in(L={:.4} R={:.4} d={:.4}) out(L={:.4} R={:.4} d={:.4}) restored_now={restored} total_restored={}",
            in_m.0, in_m.1, in_m.2, out_m.0, out_m.1, out_m.2, APM_RESTORED_COUNT.load(Ordering::Relaxed)
        ));
    }
    ret
}

unsafe extern "C" fn detour_opus_encode_float(st: *mut c_void, pcm: *const f32, frame_size: i32, data: *mut u8, max_data_bytes: i32) -> i32 {
    let orig = unsafe { orig!(ORIG_OPUS_ENCODE_FLOAT, FnOpusEncodeFloat) };
    let tracked = is_tracked_stereo_encoder(st);
    let hot = HotConfig::load();

    // Apply live config edits on the thread that owns `st` (no locks).
    if tracked {
        let gen_now = CONFIG_GEN.load(Ordering::Acquire);
        if gen_now != LAST_APPLIED_GEN.load(Ordering::Relaxed) {
            LAST_APPLIED_GEN.store(gen_now, Ordering::Release);
            let applied = unsafe { apply_opus_ctls(orig!(ORIG_OPUS_ENCODER_CTL, FnOpusEncoderCtl), st, &hot) };
            log_line(&format!("Live Opus update (mid-call): {applied}"));
        }
    }

    let mut metrics = (0.0f32, 0.0f32, 0.0f32);
    let mut frame_idx = 0u64;
    let mut boosted = [0.0f32; 5760];
    let mut effective_pcm = pcm;
    let mut clipped_any = false;

    if tracked && !pcm.is_null() && frame_size > 0 && frame_size <= 2880 {
        frame_idx = OPUS_FRAME_COUNTER.fetch_add(1, Ordering::Relaxed);
        let frames = frame_size as usize;
        let n = frames * 2;
        let src = unsafe { core::slice::from_raw_parts(pcm, n) };
        let target = f32::from_bits(GAIN_MULT_BITS.load(Ordering::Relaxed));
        let prev = f32::from_bits(LAST_APPLIED_GAIN_BITS.load(Ordering::Relaxed));
        let ramping = (target - prev).abs() > 1e-4;

        let active: &[f32] = if ramping || (target - 1.0).abs() > 1e-4 {
            // Per-frame linear ramp avoids zipper clicks when the gain changes.
            let step = if ramping { (target - prev) / frames as f32 } else { 0.0 };
            let mut g = if ramping { prev } else { target };
            for i in 0..frames {
                g += step;
                let (l, cl) = soft_limit(src[i * 2] * g);
                let (r, cr) = soft_limit(src[i * 2 + 1] * g);
                boosted[i * 2] = l;
                boosted[i * 2 + 1] = r;
                clipped_any |= cl || cr;
            }
            if ramping {
                LAST_APPLIED_GAIN_BITS.store(target.to_bits(), Ordering::Relaxed);
            }
            effective_pcm = boosted.as_ptr();
            &boosted[..n]
        } else {
            src
        };

        metrics = stereo_metrics(active);
        LAST_PEAK_L.store(metrics.0.to_bits(), Ordering::Relaxed);
        LAST_PEAK_R.store(metrics.1.to_bits(), Ordering::Relaxed);
        let peak = metrics.0.max(metrics.1);
        if peak > 2e-4 {
            LAST_TRUE_STEREO.store(metrics.2 > 1e-4 || metrics.2 > peak * 0.02, Ordering::Relaxed);
        }
    }

    let nbytes = unsafe { orig(st, effective_pcm, frame_size, data, max_data_bytes) };

    if tracked && nbytes > 0 && !data.is_null() {
        let toc = unsafe { *data };
        LAST_FRAME_BYTES.store(nbytes as u32, Ordering::Relaxed);
        LAST_TOC.store(toc as u32, Ordering::Relaxed);
        LAST_ENCODE_MS.store(now_ms(), Ordering::Release);
        if frame_idx == 0 || (frame_idx % 150 == 0 && hot.verbose_stats) {
            let peak = metrics.0.max(metrics.1);
            let verdict = if peak <= 2e-4 {
                "SILENCE"
            } else if metrics.2 > 1e-4 || metrics.2 > peak * 0.02 {
                "TRUE STEREO (L!=R)"
            } else {
                "DUAL-MONO (L==R)"
            };
            log_line(&format!(
                "opus_encode_float: frame={frame_size} bytes={nbytes} toc={toc:#04x} (stereo={}) | peakL={:.4} peakR={:.4} diffLR={:.4} -> {verdict}{}",
                toc & 0x04 != 0, metrics.0, metrics.1, metrics.2, if clipped_any { " [limiting]" } else { "" }
            ));
        }
    }
    nbytes
}

// ---------------------------------------------------------------------------
// Module discovery & hook installation
// ---------------------------------------------------------------------------

struct Found {
    bias: u64,
    phdr: *const u8,
    phnum: usize,
}

unsafe extern "C" fn phdr_cb(info: *mut sys::DlPhdrInfo, _size: usize, data: *mut c_void) -> i32 {
    let i = unsafe { &*info };
    if !i.name.is_null() && unsafe { CStr::from_ptr(i.name) }.to_bytes().ends_with(b"libdiscord_media_core.so") {
        unsafe { *(data as *mut Option<Found>) = Some(Found { bias: i.addr, phdr: i.phdr, phnum: i.phnum as usize }) };
        return 1;
    }
    0
}

fn find_media_core() -> Option<Found> {
    let mut out: Option<Found> = None;
    unsafe { sys::dl_iterate_phdr(phdr_cb, &mut out as *mut _ as *mut c_void) };
    out
}

/// Resolves and hooks; all-or-nothing so a changed build is never half-patched.
fn install_hooks(img: &Image, r: &Resolved) -> Result<usize, String> {
    let sites: [(&str, usize, &AtomicUsize); 8] = [
        (resolve::OPUS_ENCODER_CTL, detour_opus_encoder_ctl as *const () as usize, &ORIG_OPUS_ENCODER_CTL),
        (resolve::OPUS_ENCODE_FLOAT, detour_opus_encode_float as *const () as usize, &ORIG_OPUS_ENCODE_FLOAT),
        (resolve::OPUS_ENCODER_CREATE, detour_opus_encoder_create as *const () as usize, &ORIG_OPUS_ENCODER_CREATE),
        (resolve::OPUS_ENCODER_NEW, detour_opus_encoder_new as *const () as usize, &ORIG_OPUS_ENCODER_NEW),
        (resolve::CONN_SET_CODECS, detour_conn_set_codecs as *const () as usize, &ORIG_CONN_SET_CODECS),
        (resolve::VOICE_PROC_CONFIGURE, detour_voice_processing_configure as *const () as usize, &ORIG_VOICE_PROC_CONFIGURE),
        (resolve::APM_PROCESS_CAPTURE, detour_apm_process_capture as *const () as usize, &ORIG_APM_PROCESS_CAPTURE),
        (resolve::CAPTURE_CONSUMER, detour_capture_consumer as *const () as usize, &ORIG_CAPTURE_CONSUMER),
    ];
    // Validate everything first.
    let mut plan = Vec::new();
    for (name, detour, slot) in sites {
        let va = r.get(name).ok_or_else(|| format!("{name} unresolved"))?;
        let code = img.read(va, 32).ok_or_else(|| format!("{name}: prologue unreadable"))?;
        let stolen = calc_stolen_len(code).ok_or_else(|| format!("{name}: unsupported prologue"))?;
        plan.push((name, va, detour, stolen, slot));
    }
    for (name, va, detour, stolen, slot) in &plan {
        let target = (img.bias + va) as *mut u8;
        unsafe { inline::install(target, *detour, *stolen, slot) }.map_err(|e| format!("{name}: {e}"))?;
        HOOKS_ACTIVE.fetch_add(1, Ordering::Relaxed);
        log_line(&format!("hooked {name:34} @ {target:?} (stolen={stolen}B)"));
    }
    Ok(plan.len())
}

fn exe_name() -> String {
    std::fs::read_link("/proc/self/exe")
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

/// Locates the media engine, resolves and hooks it. Any error leaves Discord untouched.
fn try_hook() -> Result<usize, String> {
    let found = loop {
        if let Some(f) = find_media_core() {
            break f;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    std::thread::sleep(Duration::from_millis(100)); // let the loader finish initializing the library
    let img = unsafe { Image::from_memory(found.bias, found.phdr, found.phnum) }.map_err(|e| format!("cannot read libdiscord_media_core.so: {e}"))?;
    let resolved = resolve::resolve(&img);
    for e in &resolved.entries {
        match &e.addr {
            Ok(a) => log_line(&format!("resolved {:34} {a:#x}", e.name)),
            Err(m) => log_line(&format!("UNRESOLVED {:32} {m}", e.name)),
        }
    }
    install_hooks(&img, &resolved)
}

/// Live INI edits + status file for `phoenix-stereo status|check|watch`.
fn watcher() {
    let mut tick = 0u32;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        reload_config(false);
        tick += 1;
        if tick % 2 == 0 {
            write_status();
        }
    }
}

fn init_thread() {
    if std::env::var_os("PHOENIX_STEREO_DISABLE").is_some() {
        return;
    }
    // Only the processes that can map the media engine.
    // PHOENIX_STEREO_FORCE: skip the process-name gate (used to test the hooks from a harness).
    let exe = exe_name();
    if !matches!(exe.as_str(), "discord_media" | "discord-phoenix") && std::env::var_os("PHOENIX_STEREO_FORCE").is_none() {
        return;
    }
    let _ = std::fs::create_dir_all(paths::config_dir());
    let _ = std::fs::create_dir_all(paths::state_dir());
    let _ = reload_config(true);
    log_line(&format!("=== phoenix_stereo_hook v{} loaded in {exe} ===", env!("CARGO_PKG_VERSION")));
    set_error("waiting for libdiscord_media_core.so to load");
    let _ = std::thread::Builder::new().name("phoenix-stereo-w".into()).spawn(watcher);

    match try_hook() {
        Ok(n) => {
            set_error("");
            log_line(&format!("Ready: {n}/8 hooks active. Join or rejoin a voice channel to activate stereo."));
        }
        Err(e) => {
            set_error(&e);
            log_line(&format!("NOT HOOKING (Discord left untouched): {e}"));
        }
    }
}

extern "C" fn ctor() {
    let _ = std::thread::Builder::new().name("phoenix-stereo".into()).spawn(init_thread);
}

#[cfg(not(test))]
#[used]
#[unsafe(link_section = ".init_array")]
static INIT: extern "C" fn() = ctor;

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicUsize;

    static ORIG: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn detour(x: usize) -> usize {
        unsafe { core::mem::transmute::<usize, unsafe extern "C" fn(usize) -> usize>(ORIG.load(Ordering::Acquire))(x) + 1000 }
    }

    /// Builds `fn(x) { <prologue with 6 pushes + sub rsp> ; return x + 5 }` in an RWX page,
    /// hooks it, and checks the detour runs and reaches the relocated original.
    #[test]
    fn inline_hook_redirects_and_preserves_original() {
        let code: &[u8] = &[
            0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x53, // push rbp,r15,r14,r13,r12,rbx
            0x48, 0x83, 0xec, 0x18, // sub rsp,0x18
            0x48, 0x8d, 0x47, 0x05, // lea rax,[rdi+5]
            0x48, 0x83, 0xc4, 0x18, // add rsp,0x18
            0x5b, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0x5d, // pops
            0xc3,
        ];
        unsafe {
            let page = sys::mmap(core::ptr::null_mut(), sys::PAGE, 7, sys::MAP_PRIVATE | sys::MAP_ANONYMOUS, -1, 0) as *mut u8;
            assert_ne!(page as isize, -1);
            core::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            let f: unsafe extern "C" fn(usize) -> usize = core::mem::transmute(page);
            assert_eq!(f(1), 6);
            let stolen = calc_stolen_len(core::slice::from_raw_parts(page, 32)).unwrap();
            inline::install(page, detour as *const () as usize, stolen, &ORIG).unwrap();
            assert_eq!(f(1), 1006);
            assert_eq!(f(10), 1015);
        }
    }
}
