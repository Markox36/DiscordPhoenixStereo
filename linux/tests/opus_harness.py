# Exercises the opus_encoder_create/ctl/encode_float detours on the real libdiscord_media_core.so (no Discord needed).
# PHOENIX_STEREO_FORCE=1 PHOENIX_STEREO_DIR=/tmp/phx LD_PRELOAD=target/release/libphoenix_stereo_hook.so python3 linux/tests/opus_harness.py
# Expect bitrate 510000, vbr 0, signal 3002, max_bw 1105, dtx 0, complexity 10, force_ch 2, 1275-byte stereo CELT packet (TOC 0xfc).
import ctypes, os, subprocess, time, math, re
CLI=os.path.join(os.path.dirname(__file__),'../../target/release/phoenix-stereo')
V=subprocess.run([CLI,'verify'],stdout=subprocess.PIPE,text=True).stdout
CORE=re.search(r'Target: (.*)',V)[1]
VA={m[1]:int(m[2],16) for m in re.finditer(r'OK +(\S+) +(0x[0-9a-f]+)',V)}
lib=ctypes.CDLL(CORE)
base=min(int(l.split('-')[0],16) for l in open('/proc/self/maps') if l.rstrip().endswith('libdiscord_media_core.so'))
print("base",hex(base))
time.sleep(2.0)   # hook thread polls every 500ms
fn=lambda va,res,*args: ctypes.CFUNCTYPE(res,*args)(base+va)
create=fn(VA['opus_encoder_create'],ctypes.c_void_p,ctypes.c_int,ctypes.c_int,ctypes.c_int,ctypes.POINTER(ctypes.c_int))
ctl=fn(VA['opus_encoder_ctl'],ctypes.c_int,ctypes.c_void_p,ctypes.c_int,ctypes.c_void_p,ctypes.c_void_p)
enc=fn(VA['opus_encode_float'],ctypes.c_int,ctypes.c_void_p,ctypes.c_void_p,ctypes.c_int,ctypes.c_void_p,ctypes.c_int)
def getint(st,req):
    v=ctypes.c_int(0); r=ctl(st,req,ctypes.addressof(v),None); return r,v.value
err=ctypes.c_int(0)
st=create(48000,2,2048,ctypes.byref(err))   # app = VOIP on purpose, hook should still force stereo settings
print("create err",err.value,"st",hex(st or 0))
# GET requests: BITRATE 4003, VBR 4007, SIGNAL 4025, MAX_BANDWIDTH 4005, DTX 4017, COMPLEXITY 4011, FORCE_CHANNELS 4023
for name,req in (("bitrate",4003),("vbr",4007),("signal",4025),("max_bw",4005),("dtx",4017),("complexity",4011),("force_ch",4023)):
    print(f"  {name:10}",getint(st,req))
# app tries to downgrade bitrate -> hook must override
ctl(st,4002,ctypes.c_void_p(32000),None)
print("  bitrate after app SET 32000:",getint(st,4003))
N=960
pcm=(ctypes.c_float*(N*2))()
for i in range(N):
    pcm[2*i]=0.3*math.sin(2*math.pi*440*i/48000); pcm[2*i+1]=0.3*math.sin(2*math.pi*660*i/48000)
out=(ctypes.c_ubyte*4000)()
n=enc(st,ctypes.addressof(pcm),N,ctypes.addressof(out),4000)
print("encoded bytes",n,"TOC",hex(out[0]),"stereo bit",bool(out[0]&4))
