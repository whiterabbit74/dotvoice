import numpy as np, onnxruntime as ort, onnx
from onnx import numpy_helper as nh
import os; M=os.path.join(os.environ.get('WAKE_DATA',os.path.expanduser('~/Work/dot2-wake-data')),'models')
mel=ort.InferenceSession(M+'/melspectrogram.onnx'); emb=ort.InferenceSession(M+'/embedding_model.onnx')
W={t.name:nh.to_array(t) for t in onnx.load(M+'/hey_jarvis_v0.1.onnx').graph.initializer}
def embs(a, lead=None):
    """int16 audio -> (n,96) embeddings every 80 ms; window ending at index i covers E[i-15..i]."""
    pad = lead if lead is not None else np.zeros(16000*2,np.int16)
    a=np.concatenate([pad,a]).astype(np.float32)
    m=mel.run(None,{mel.get_inputs()[0].name:a[None,:]})[0].squeeze()/10+2
    return np.array([emb.run(None,{emb.get_inputs()[0].name:m[i-76:i][None,:,:,None].astype(np.float32)})[0].squeeze() for i in range(76,m.shape[0]+1,8)]), len(pad)
def windows(E): return np.stack([E[i-16:i] for i in range(16,len(E)+1)]) if len(E)>=16 else np.zeros((0,16,96),np.float32)
def _mlp(x,p):
    ln=lambda h,w,b:(h-h.mean(-1,keepdims=True))/np.sqrt(((h-h.mean(-1,keepdims=True))**2).mean(-1,keepdims=True)+1e-5)*w+b
    h=x.reshape(len(x),-1)@W[p+'.1.weight'].T+W[p+'.1.bias']; h=np.maximum(ln(h,W[p+'.2.weight'],W[p+'.2.bias']),0)
    h=h@W[p+'.4.weight'].T+W[p+'.4.bias']; h=np.maximum(ln(h,W[p+'.5.weight'],W[p+'.5.bias']),0)
    return 1/(1+np.exp(-(h@W[p+'.7.weight'].T+W[p+'.7.bias'])[:,0]))
def stock(X):
    p1=_mlp(X,'model'); p2=_mlp(X,'verifier_model'); return p1,p2,np.where(p1>=0.5,p2,p1)
def wtime(j,padlen): return (76+8*(j+16-1))*0.01 + 0.0 - padlen/16000   # end-of-window time in audio seconds (approx)
