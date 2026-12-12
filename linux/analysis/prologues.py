import sys,os; sys.path.insert(0,os.path.dirname(__file__))
from pdis import *
F={'opus_encoder_new':0x45d5500,'opus_encoder_create':0x56970a0,'opus_encoder_ctl':0x569c8c0,'opus_encode_float':0x569c750,
'conn_set_codecs':0x473bc60,'voice_proc_configure':0x589fe30,'apm_process_capture':0x5836a60,'capture_fmt_consumer':0x4655b70}
for k,a in F.items():
    tot=0; bad=None; ins=[]
    for i in dis(a,64):
        rip=any(o.type==X86_OP_MEM and o.mem.base==X86_REG_RIP for o in i.operands)
        br=i.group(CS_GRP_JUMP) or i.group(CS_GRP_CALL) or i.group(CS_GRP_RET)
        if rip or br: bad=i; break
        tot+=i.size; ins.append(f"{i.mnemonic} {i.op_str}")
        if tot>=14: break
    print(f"{k:22} {a:#x} stolen={tot}B {'OK' if tot>=14 and not bad else 'BAD: '+str(bad and (bad.mnemonic,bad.op_str))}  | {'; '.join(ins)}")
