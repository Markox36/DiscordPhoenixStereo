#!/usr/bin/env python3
"""Prototype structural resolver for the 9 stereo hooks in Discord Phoenix's Linux
libdiscord_media_core.so (stripped ELF, no symbols). Mirrors shared/src/lib.rs
(Windows) but anchored on version-stable facts (constants, struct offsets, call graph)
instead of register allocation.  Usage: resolve_linux.py [path-to-.so]"""
import re, sys, os
sys.path.insert(0, os.path.dirname(__file__))
if len(sys.argv) > 1: os.environ['PHX_SO'] = sys.argv[1]
from pdis import *

def uniq(name, hits):
    hits = sorted(set(hits))
    return hits[0] if len(hits) == 1 else (None if not hits else ('AMBIGUOUS', hits))

def got_call_target(va, insn_len=6):
    """va = address of `ff 15 disp32` ; return value the GOT slot is relocated to"""
    d = int.from_bytes(T[va-TVA+2:va-TVA+6], 'little', signed=True)
    return slot_target(va + insn_len + d)

def calls_in(fn, limit=None):
    """ordered list of (call_site, target) for direct E8 and GOT-indirect FF15 calls"""
    s, e = fn, fn_end(fn)
    out = []
    for i in dis(s, e - s):
        if i.mnemonic == 'call':
            op = i.operands[0]
            if op.type == X86_OP_IMM: out.append((i.address, op.imm))
            elif op.type == X86_OP_MEM and op.mem.base == X86_REG_RIP:
                t = slot_target(i.address + i.size + op.mem.disp)
                out.append((i.address, t if isinstance(t, int) else None))
    return out

R = {}
# 1. OpusEncoder::new  : `mov edx,2 ; mov ecx,64000 ; call [GOT]` (initial bitrate set)
h = find(rb'\xba\x02\x00\x00\x00\xb9\x00\xfa\x00\x00\xff\x15')
R['opus_encoder_new'] = uniq('new', [fn_of(a) for a in h])
new = R['opus_encoder_new']
site = sorted(h)[0]
bitrate_wrapper = got_call_target(site + 10)
# first call in new -> Encoder::new wrapper -> first GOT call = opus_encoder_create
cs = calls_in(new)
create_wrapper = cs[0][1]
cand = calls_in(create_wrapper)[0][1]
R['opus_encoder_create'] = cand if find_re(rb'\x81\xff\x80\xbb\x00\x00', cand) else None  # must test edi==48000
# 2. opus_encoder_ctl : inside bitrate wrapper `mov esi,0xfa2 ; ... call [GOT]`
b = code(bitrate_wrapper, fn_end(bitrate_wrapper) - bitrate_wrapper)
m = re.search(rb'\xbe\xa2\x0f\x00\x00.{0,12}?\xff\x15', b, re.S)
R['opus_encoder_ctl'] = got_call_target(bitrate_wrapper + m.end() - 2)
# 3. opus_encode_float : only fn that calls opus_encode_native with `mov r9d,0x18; push 1`
h = find(rb'\x41\xb9\x18\x00\x00\x00\x6a\x01\x41[\x50-\x57]\x41[\x50-\x57]\x6a\xfe\x6a\x00\x50\x56\xe8')
R['opus_encode_float'] = uniq('enc', [fn_of(a) for a in h])
# 4. Conn::set_codecs
cands = []
for a in find(rb'[\x48\x4c]\x8d[\x46\x4e\x56\x5e\x66\x6e\x76\x7e]\x38'):
    s = fn_of(a); body = code(s, fn_end(s) - s)
    if (re.search(rb'[\x48\x4c]\x8b[\x46\x4e\x56\x5e\x66\x6e\x76\x7e]\x28', body) and
        re.search(rb'[\x48\x4c]\x8b[\x46\x4e\x56\x5e\x66\x6e\x76\x7e]\x30', body) and
        re.search(rb'[\x48\x49]\xc1[\xe0-\xe7]\x05', body) and
        re.search(rb'\x3a[\x40-\x7f]\x58', body) and          # cmp r8, byte [reg+0x58]  (stereo_send)
        re.search(rb'\x44\x89\x44\x24[\x00-\x7f]', body[:0x40])):  # spills r8d (a5:u32) early
        cands.append(s)
R['conn_set_codecs'] = uniq('conn', cands)
# 5. VoiceProcessingStage::configure : [rsi+0x630] load + 0x67b + 0x67e
f = lambda p: {fn_of(a) for a in find(p)}
R['voice_proc_configure'] = uniq('vp', f(rb'\x48\x8b[\xb6\x86\x8e\x96\x9e\xa6\xae]\x30\x06\x00\x00') & f(rb'[\x80-\xbf]\x7b\x06\x00\x00') & f(rb'[\x80-\xbf]\x7e\x06\x00\x00'))
# 6. AudioProcessing::process_capture : [rsi+0x488] load + imul reg,0x1e0
R['apm_process_capture'] = uniq('apm', f(rb'[\x48\x4c]\x8b[\x86\x8e\x96\x9e\xa6\xae\xb6\xbe]\x88\x04\x00\x00') & f(rb'[\x48-\x4f]\x69[\xc0-\xff]\xe0\x01\x00\x00'))
# 7/8. capture-format consumer (stands in for AudioDeviceManager::open/reopen_device on Linux):
#      movzx r32, word [reg+0x73c] ; test r16,r16 ; ... ; cmp r16,2  inside one fn that also uses [reg+0x12c0]
cands = []
for a in find(rb'\x0f\xb7[\x80-\xbf]\x3c\x07\x00\x00'):
    s = fn_of(a); body = code(s, fn_end(s) - s)
    if re.search(rb'\x66\x83[\xf8-\xff]\x02', body[a - s:a - s + 0x20]):
        cands.append(s)
R['capture_fmt_consumer'] = uniq('cap', cands)
R['capture_sr_off'], R['capture_ch_off'] = 0x738, 0x73c

known = {'opus_encoder_new':0x45d5500,'opus_encoder_create':0x56970a0,'opus_encoder_ctl':0x569c8c0,
 'opus_encode_float':0x569c750,'conn_set_codecs':0x473bc60,'voice_proc_configure':0x589fe30,
 'apm_process_capture':0x5836a60,'capture_fmt_consumer':0x4655b70}
for k, v in R.items():
    flag = ''
    if k in known: flag = '  OK' if v == known[k] else '  MISMATCH (expected %#x)' % known[k]
    print(f"{k:24} {v if isinstance(v,tuple) else (hex(v) if v else None)}{flag}")
