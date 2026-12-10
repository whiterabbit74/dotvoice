# Personal verifier on top of the stock hey_jarvis main model (openWakeWord custom-verifier recipe:
# StandardScaler + LogisticRegression(C) on flattened 16x96 windows).
import sys,glob,wave,numpy as np
import os; S=os.environ.get('WAKE_DATA',os.path.expanduser('~/Work/dot2-wake-data')); sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from feat import embs,windows,stock,wtime
from raw9 import load9,fw16
from sklearn.linear_model import LogisticRegression
from sklearn.preprocessing import StandardScaler
rng=np.random.default_rng(0)
B=float(sys.argv[1]) if len(sys.argv)>1 else 0.01
def rd(p):
    if p.endswith('.wav'): w=wave.open(p); return np.frombuffer(w.readframes(w.getnframes()),np.int16)
    return np.frombuffer(open(p,'rb').read(),np.int16)
def stream(a): E,pl=embs(a); X=windows(E); return X.astype(np.float32),np.array([wtime(j,pl) for j in range(len(X))])
v1=load9(S+'/run1.raw'); room=fw16(v1[:,6],24).astype(float)
fr=room[:len(room)//1280*1280].reshape(-1,1280); r=np.sqrt((fr**2).mean(1)); nf=np.percentile(r,20)
idx=np.where(r>nf*3)[0]; quiet=np.ones(len(room),bool)
for i in idx: quiet[max(0,(i-12)*1280):(i+20)*1280]=False
room=room[quiet]; print('тихий фон комнаты, с:',len(room)/16000)
def tts_streams(files,gains=(1.0,0.25,0.06)):
    out=[]
    for p in files:
        a=rd(p).astype(float)
        if len(a)<8000: continue
        for g in gains:
            st=rng.integers(0,len(room)-len(a)-48000); bg=room[st:st+len(a)+48000].copy(); bg[24000:24000+len(a)]+=a*g
            out.append(stream(np.clip(bg,-32768,32767).astype(np.int16)))
    return out
d=np.load(S+'/ds.npz')
VAL_RADIO=('vesti','kroq')
P=[];N=[]
for k in ('run1','run1_mix'):
    X=d[k+'_X'].astype(np.float32); y=d[k+'_y']; P.append(X[y==1]); N.append(X[y==0])
N.append(d['talkA_X'].astype(np.float32))
for k in d.files:
    if k.startswith('radio_') and k.endswith('_X') and not any(r in k for r in VAL_RADIO): N.append(d[k].astype(np.float32))
tr_tts=tts_streams(sorted(glob.glob(S+'/ttsneg/t*.pcm'))+sorted(glob.glob(S+'/ttsneg/mm*.wav')))
for X,_ in tr_tts: N.append(X)
music={}
for p in sorted(glob.glob(S+'/neg2/*.wav')):
    X,T=stream(rd(p)); k=p.split('/')[-1][:-4]; cut=T<600
    N.append(X[cut])
    if (~cut).sum()>10: music[k]=(X[~cut],T[~cut])
Xp=np.concatenate(P); Xn=np.concatenate(N)
pp=stock(Xp)[0]; Xp=Xp[pp>=B]
print(f'B={B}: позитивов {len(Xp)}, негативов {len(Xn)}')
sc=StandardScaler().fit(np.concatenate([Xp,Xn]).reshape(len(Xp)+len(Xn),-1))
C=float(sys.argv[2]) if len(sys.argv)>2 else 0.001
lr=LogisticRegression(random_state=0,max_iter=3000,C=C,class_weight='balanced').fit(sc.transform(np.concatenate([Xp,Xn]).reshape(len(Xp)+len(Xn),-1)),np.r_[np.ones(len(Xp)),np.zeros(len(Xn))])
def comb(X):
    p1=stock(X)[0]; v=lr.predict_proba(sc.transform(X.reshape(len(X),-1)))[:,1]; return np.where(p1>=B,v,p1)
def events(s,T,thr,nf=2):
    ev=[]; run=0
    for i,x in enumerate(s):
        run=run+1 if x>=thr else 0
        if run==nf and (not ev or T[i]-ev[-1]>2.0): ev.append(T[i])
    return ev
anch=list(d['anch_run2']); v2=load9(S+'/run2.raw'); Xv,Tv=stream(fw16(v2[:,6],24)); talk=Tv>137.5
val={'радио vesti/kroq':[stream(rd(S+f'/neg/{k}.wav')) for k in VAL_RADIO],
     'голос ассистента (другие голоса)':tts_streams(sorted(glob.glob(S+'/tts2/*.pcm'))+sorted(glob.glob(S+'/tts2/m*.wav'))),
     'рэп/трэп/русрадио (5 мин каждая)':list(music.values())}
models={'стандарт+их проверка':lambda X: stock(X)[2],'стандарт без проверки':lambda X: stock(X)[0],'стандарт+наша проверка':comb,'текущая на колонке (dot2)':lambda X: np.array([_cur.run(None,{'x.1':x[None]})[0][0,0] for x in X])}
_cur_path=os.path.dirname(os.path.abspath(__file__))+'/hey_jarvis_dot2.onnx'  # an earlier own model, if any
if os.path.exists(_cur_path): import onnxruntime as _o; _cur=_o.InferenceSession(_cur_path)
else: models.pop('текущая на колонке (dot2)')
hours={k:sum(len(T) for _,T in v)*0.08/3600 for k,v in val.items()}; hours['твоя речь']=talk.sum()*0.08/3600
print('часы проверки:',{k:round(h*60,1) for k,h in hours.items()},'мин')
for name,f in models.items():
    sv=f(Xv); vs={k:[(f(X),T) for X,T in v] for k,v in val.items()}
    print('==',name)
    for thr in (0.15,0.3,0.5,0.7,0.9,0.95,0.98):
        ev=events(sv,Tv,thr); hit=sum(any(a-1.6<=e<=a+0.8 for e in ev) for a in anch)
        fp={k:sum(len(events(s,T,thr)) for s,T in v) for k,v in vs.items()}; fp['твоя речь']=len(events(sv[talk],Tv[talk],thr))
        print(f'  порог {thr:.2f}: найдено {hit}/{len(anch)}  ложных: '+', '.join(f'{k} {n}' for k,n in fp.items()))
import pickle; pickle.dump((B,sc,lr),open(S+f'/verifier_B{B}_C{C}.pkl','wb'))

import onnx, onnxruntime as ort
from onnx import helper as oh, numpy_helper as nh, TensorProto as TP
m=onnx.load(S+'/models/hey_jarvis_v0.1.onnx'); g=m.graph
keep=[]; 
for n in g.node:
    keep.append(n)
    if 'p1.1' in n.output: break
used={i for n in keep for i in n.input}
inits=[t for t in g.initializer if t.name in used]
w=(lr.coef_[0]/sc.scale_).astype(np.float32)[None,:]; b=np.array([lr.intercept_[0]-(lr.coef_[0]*sc.mean_/sc.scale_).sum()],np.float32)
inits+=[nh.from_array(w,'dot2v.weight'),nh.from_array(b,'dot2v.bias'),nh.from_array(np.array(B,np.float32).reshape(1,1),'dot2v.gate')]
keep+=[oh.make_node('Gemm',['input','dot2v.weight','dot2v.bias'],['dot2v.logit'],transB=1),
       oh.make_node('Sigmoid',['dot2v.logit'],['dot2v.p']),
       oh.make_node('GreaterOrEqual',['p1.1','dot2v.gate'],['dot2v.cond']),
       oh.make_node('Where',['dot2v.cond','dot2v.p','p1.1'],['53'])]
ng=oh.make_graph(keep,'hey_jarvis_dot2v',list(g.input),list(g.output),inits)
nm=oh.make_model(ng,opset_imports=[oh.make_opsetid('',13)]); nm.ir_version=7
onnx.checker.check_model(nm); out=S+'/hey_jarvis_dot2v.onnx'; onnx.save(nm,out)
se=ort.InferenceSession(out); o=np.array([se.run(None,{'x.1':x[None]})[0][0,0] for x in Xv]); r=comb(Xv)
print('ONNX vs numpy max diff',np.abs(o-r).max(), 'size',len(open(out,'rb').read()))
