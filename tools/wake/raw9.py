import numpy as np
def load9(p):
    b=np.fromfile(p,dtype=np.uint8); b=b[:len(b)//27*27].reshape(-1,9,3).astype(np.int32)
    v=b[:,:,0]|(b[:,:,1]<<8)|(b[:,:,2]<<16)
    return np.where(v&0x800000,v-(1<<24),v)   # int24 per channel
def fw16(v24,gain_db):
    g=int(10**(gain_db/20)*4096+0.5)
    return np.clip((v24.astype(np.int64)*g)>>20,-32768,32767).astype(np.int16)
