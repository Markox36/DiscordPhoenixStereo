# Phoenix Stereo - Linux mapping (phase 1)

Target: `~/.config/discord/phoenix-2.0.101321/lib/discord-phoenix/libdiscord_media_core.so`
sha256 `dec8615851a117812f25fc4c18bbff309958646b32e51bbe0087ef3b3d89414f`  build-id `NT_GNU_BUILD_ID
45d0635430fbc20927cd02a4383f26dc3ba05d4e`
ELF x86-64, stripped, only export `dme_get_interface`. Rust (LTO) + vendored libopus. All offsets are
vaddr (= file offset for .text, base 0 PIE). Function bounds come from `.eh_frame_hdr` (exact, no prologue walking).

| # | Hook (same role as Windows) | vaddr | SysV args | Anchor used (stable, register-independent) |
|---|---|---|---|---|
| 1 | `OpusEncoder::new` | 0x45d5500 | rdi=out, esi=pt, edx=stereo_enum(0 VOIP 1ch / 1 AUDIO 2ch), rcx=cfg | unique `mov edx,2; mov ecx,64000; call [GOT]` |
| 2 | `opus_encoder_create` | 0x56970a0 | edi=Fs, esi=ch, edx=app, rcx=&err | 1st GOT call of the Encoder::new wrapper called from #1; contains `cmp edi,48000` |
| 3 | `opus_encoder_ctl` (variadic) | 0x569c8c0 | rdi=st, esi=req, rdx/rcx=args | in set_bitrate wrapper (the `call [GOT]` after `mov esi,0xfa2`) |
| 4 | `opus_encode_float` | 0x569c750 | rdi=st, rsi=pcm, edx=frame, rcx=data, r8d=max | only fn with `mov r9d,0x18; push 1; ...; call opus_encode_native` |
| 5 | `Conn::set_codecs` | 0x473bc60 | rdi=conn, rsi=selection, rdx, rcx, r8d | `[rsi+0x28],[rsi+0x30],lea [rsi+0x38], shl 5, cmp r,[rsi+0x58]`; `stereo_send` = selection+0x58 |
| 6 | `VoiceProcessingStage::configure` | 0x589fe30 | rdi=out, rsi=stage, rdx=capture_channels, cl=sr_enum | `[rsi+0x630]` + `+0x67b` (multi_channel_capture) + `+0x67e` (collapse_mono) |
| 7 | `AudioProcessing::process_capture` | 0x5836a60 | rdi=out, rsi=apm, rdx=samples, rcx=len, r8=meta | `[rsi+0x488]` (channels) + `imul r,0x1e0` (len == ch*480) |
| 8/9 | capture-format consumer (replaces `open_device`/`reopen_device`) | 0x4655b70 | rdi=this | `movzx r32,word [this+0x73c]; cmp r16,2`; reason string "capture channels" |

Capture format in the manager struct: sample_rate u32 @ +0x738, channels u16 @ +0x73c (0xffff = unset). Same offsets as Windows 2.0 stable.

## Differences vs Windows
* #8/#9: Linux has no separate open_device/reopen_device (LTO inlined). Capture channels are written by the
  device-event handler (0x4615630 writes this+0x73c from the device's reported format) and consumed by 0x4655b70,
  which clamps to 1..2 and compares with the active config ([this+0xf18]); a change triggers a stream restart.
  Plan: hook 0x4655b70 and force this+0x73c 1 -> 2 (when sr in 8k..192k) before calling the original. UNVERIFIED at runtime.
* All 8 functions are Rust/LTO with plain SysV calling convention; Rust-ABI out-pointers use rdi (Windows: rcx).
* opus calls from Rust go through GOT slots (R_X86_64_RELATIVE), but `VoiceProcessingStage::configure` etc. are also
  reached via vtables, so inline hooks (14-byte absolute jmp; every prologue verified free of RIP-relative/branch in
  the first >=14 bytes, see prologues.py) are preferred over GOT patching.
* encode_float uses libopus 1.5.x layout (`push 1` float_api); ctl is variadic -> detour must forward rdx/rcx unchanged.

Tools: `pdis.py` (capstone helpers, .eh_frame_hdr fn bounds, GOT/RELATIVE resolution), `resolve_linux.py` (prototype resolver,
prints the table above), `prologues.py` (stolen-length check). venv: `python3 -m venv /tmp/ana && /tmp/ana/bin/pip install capstone`.

## Build 2.0.102204
* Capture channels moved from +0x73c to +0x824 (consumer 0x48f4c40); 0 now means unset and is treated as mono. The resolver
  anchors on the "capture channels" reason string and reads the offset from the matched `movzx`. The other 7 sites kept their
  signatures and struct offsets.
* `pdis.py` and `resolve_linux.py` still hardcode the 2.0.101321 layout.

## Phase 2 findings
* On this install the media engine is mapped **in-process** in `discord-phoenix` (log: "PhoenixMediaEngine (rust, linked)");
  `discord_media` (out-of-process) also links the same library. The hook is active in both and idle in every other process.
* The hook only affects a process started with it preloaded: quit Discord, then `phoenix-stereo launch`.
* Verified without Discord: all 8 sites resolve and hook inside a real `discord_media` process; the three Opus detours were
  exercised through the real libopus (`linux/tests/opus_harness.py`). Not yet exercised: set_codecs, VoiceProcessingStage::configure,
  process_capture and the capture-format consumer (need a live voice session).
