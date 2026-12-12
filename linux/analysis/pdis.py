import re, sys, os
from capstone import *
from capstone.x86 import *
SO=os.environ.get('PHX_SO') or os.path.expanduser('~/.config/discord/phoenix-2.0.101321/lib/discord-phoenix/libdiscord_media_core.so')
f=open(SO,'rb').read()
TVA=0x1b18000; TOFF=0x1b18000; TSZ=0x480a0d0
T=f[TOFF:TOFF+TSZ]
md=Cs(CS_ARCH_X86,CS_MODE_64); md.detail=True
def code(va,n): return T[va-TVA:va-TVA+n]
def dis(va,n=0x100,maxi=None,stop_ret=False):
    out=[]
    for i in md.disasm(code(va,n),va):
        out.append(i)
        if maxi and len(out)>=maxi: break
        if stop_ret and i.mnemonic in('ret',): break
    return out
def show(va,n=0x100,**k):
    for i in dis(va,n,**k): print(f"  {i.address:#x}: {i.bytes.hex():<24} {i.mnemonic} {i.op_str}")
def find(pat,flags=re.S):
    p=re.compile(pat,flags); return [TVA+m.start() for m in p.finditer(T)]
def callers(target):
    # E8 rel32 and E9 jmp
    r=[]
    for m in re.finditer(rb'[\xe8\xe9]',T):
        o=m.start()
        if o+5>len(T): continue
        rel=int.from_bytes(T[o+1:o+5],'little',signed=True)
        if TVA+o+5+rel==target: r.append((TVA+o,T[o]==0xe8))
    return r
def func_start(va,maxback=0x2000):
    # heuristic: look back for ret/int3/jmp padding followed by aligned start
    a=va
    while a>va-maxback:
        a-=1
        if T[a-TVA-0]==0xcc and (a+1)%16==0 or False: pass
    return None
if __name__=='__main__':
    pass

# ---- function starts via .eh_frame_hdr ----
import struct, subprocess, bisect
HDR_VA=0x146a244
def _load_fns():
    off=HDR_VA  # va==file offset for this segment
    ver,ptr_enc,cnt_enc,tab_enc=f[off],f[off+1],f[off+2],f[off+3]
    assert ver==1 and cnt_enc==0x03 and tab_enc==0x3b, (ptr_enc,cnt_enc,tab_enc)
    # eh_frame_ptr encoded ptr_enc (skip 4 bytes if sdata4 pcrel=0x1b)
    p=off+4+4
    n=struct.unpack_from('<I',f,p)[0]; p+=4
    starts=[]
    for i in range(n):
        loc,fde=struct.unpack_from('<ii',f,p+8*i)
        starts.append(HDR_VA+loc)
    return starts
FNS=_load_fns()
def fn_of(va):
    i=bisect.bisect_right(FNS,va)-1
    return FNS[i] if i>=0 else None
def fn_end(va):
    i=bisect.bisect_right(FNS,va)
    return FNS[i] if i<len(FNS) else None
# ---- GOT slot resolution via .rela.dyn ----
REL={}; SYM={}
def _load_rel():
    out=subprocess.check_output(['readelf','-rW',SO]).decode()
    for l in out.splitlines():
        p=l.split()
        if len(p)>=4 and re.fullmatch(r'[0-9a-f]{16}',p[0]):
            slot=int(p[0],16)
            if p[2]=='R_X86_64_RELATIVE': REL[slot]=int(p[3],16)
            elif len(p)>=5: SYM[slot]=p[4]
_load_rel()
def slot_target(slot):
    if slot in REL: return REL[slot]
    if slot in SYM: return SYM[slot]
    return None
def ann(i):
    # annotate rip-relative call/jmp targets
    s=''
    if i.mnemonic in('call','jmp'):
        for op in i.operands:
            if op.type==X86_OP_MEM and op.mem.base==X86_REG_RIP:
                slot=i.address+i.size+op.mem.disp
                t=slot_target(slot)
                s=f'  ; GOT[{slot:#x}] -> {t:#x}' if isinstance(t,int) else f'  ; GOT[{slot:#x}] -> {t}'
            elif op.type==X86_OP_IMM: s=f'  ; fn@{fn_of(op.imm):#x}' if fn_of(op.imm) else ''
    elif i.mnemonic=='lea':
        for op in i.operands:
            if op.type==X86_OP_MEM and op.mem.base==X86_REG_RIP:
                s=f'  ; =>{i.address+i.size+op.mem.disp:#x}'
    return s
def fshow(va,n=None):
    s=fn_of(va); e=fn_end(va) if n is None else va+n
    print(f"-- fn {s:#x}..{e:#x} (len {e-s:#x})") if n is None else None
    for i in dis(va,(e-va) if n is None else n):
        print(f"  {i.address:#x}: {i.mnemonic} {i.op_str}{ann(i)}")

def xrefs_lea(target):
    """find lea r64,[rip+d] whose target == target (addresses in .text)"""
    r=[]
    for m in re.finditer(rb'[\x48\x4c]\x8d[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]',T):
        o=m.start()
        d=int.from_bytes(T[o+3:o+7],'little',signed=True)
        if TVA+o+7+d==target: r.append(TVA+o)
    return r

def find_re(pat,fn):
    return re.search(pat,code(fn,fn_end(fn)-fn)) is not None
