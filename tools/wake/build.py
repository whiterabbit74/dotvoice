# Build embedding windows + labels. Saves ds.npz
import sys, json, glob, wave, numpy as np
import os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); from feat import embs, windows, stock, wtime; from raw9 import load9, fw16
S=os.environ.get('WAKE_DATA',os.path.expanduser('~/Work/dot2-wake-data')); rng=np.random.default_rng(0)
def rd(p): w=wave.open(p); return np.frombuffer(w.readframes(w.getnframes()),np.int16)
radio={p.split('/')[-1][:-4]:rd(p) for p in sorted(glob.glob(S+'/neg/*.wav'))}
def bursts(a, tmax):
    fr=a[:len(a)//1280*1280].reshape(-1,1280).astype(float); r=np.sqrt((fr**2).mean(1)); nf=np.percentile(r,20)
    on=r>nf*3; out=[]; i=0
    while i<len(on):
        if on[i]:
            j=i
            while j<len(on) and (on[j] or (j+3<len(on) and on[j+1:j+4].any())): j+=1
            d=(j-i)*0.08
            if 0.25<=d<=1.8 and i*0.08<tmax: out.append((i*0.08,j*0.08))
            i=j
        else: i+=1
    return out
def label(T, bs, tmax):
    y=np.zeros(len(T),np.int8)  # 0 neg, 1 pos, -1 ignore
    for b0,b1 in bs:
        y[(T>=b0+0.2)&(T<=b1+0.8)]=-1
        y[(T>=b1-0.08)&(T<=b1+0.4)]=1
    y[T>tmax]=np.where(y[T>tmax]==1,-1,y[T>tmax])
    return y
out={}
def add(key,X,y):
    out.setdefault(key+'_X',[]).append(X.astype(np.float16)); out.setdefault(key+'_y',[]).append(y)
def stream(a): E,pl=embs(a); X=windows(E); T=np.array([wtime(j,pl) for j in range(len(X))]); return X,T
def bursts2(a,tmax,k=3,gap=7):
    fr=a[:len(a)//1280*1280].reshape(-1,1280).astype(float); r=np.sqrt((fr**2).mean(1)); nf=np.percentile(r,20)
    idx=np.where(r>nf*k)[0]; segs=[]
    for i in idx:
        if segs and i-segs[-1][1]<=gap: segs[-1][1]=i
        else: segs.append([i,i])
    return [(x*0.08,(y+1)*0.08) for x,y in segs if x*0.08<tmax]
anchors={}
for run,tmax,talk0 in (('run1',101,None),('run2',93,94)):
    v=load9(S+f'/{run}.raw')
    streams={}
    for ch in range(7):
        for db in ((18,24,30) if ch==6 else (24,)):
            streams[(ch,db)]=stream(fw16(v[:,ch],db))
    T=streams[(6,24)][1]; n=min(len(x[0]) for x in streams.values())
    P=np.max([stock(streams[(c,24)][0][:n].astype(np.float32))[0] for c in range(7)],0); T=T[:n]
    # anchors: peaks of max-channel p1 > 0.15, >= 2 s apart, before tmax
    order=np.argsort(-P); an=[]
    for i in order:
        if P[i]<0.15: break
        if T[i]>tmax+0.5: continue
        if all(abs(T[i]-T[j])>2.0 for j in an): an.append(i)
    an=sorted(an); anchors[run]=[(round(float(T[i]),1),round(float(P[i]),2)) for i in an]
    print(run,'anchors',len(an),anchors[run])
    y=np.zeros(n,np.int8)
    for b0,b1 in bursts2(fw16(v[:,6],24),tmax): y[(T>=b0)&(T<=b1+1.0)]=-1   # unlabeled speech near wake attempts: ignore
    for i in an:
        y[(T>=T[i]-1.2)&(T<=T[i]+0.8)]=-1; y[max(0,i-2):i+3]=1
    for (ch,db),(X,_) in streams.items():
        if talk0:
            add('talkA',X[:n][(T>talk0)&(T<=talk0+43)],np.zeros(((T>talk0)&(T<=talk0+43)).sum(),np.int8))
            add('talkB',X[:n][T>talk0+43],np.zeros((T>talk0+43).sum(),np.int8))
            yy=y.copy(); yy[T>talk0]=-1; add(run,X[:n],yy)
        else: add(run,X[:n],y)
    for ch in range(7):
        rk=list(radio)[rng.integers(len(radio))]; r=radio[rk][:len(v)].astype(float)
        a=fw16(v[:,ch],24).astype(float); g=0.5*np.sqrt((a**2).mean()/max((r**2).mean(),1))
        X,_=stream(np.clip(a+g*np.pad(r,(0,len(a)-len(r))),-32768,32767).astype(np.int16)); add(run+'_mix',X[:n],y)
    print(run,'done')
# synthetic positives into room noise
v=load9(S+'/run1.raw'); room=fw16(v[:,6],24)
bs=bursts2(room,101); quiet=np.ones(len(room),bool)
for b0,b1 in bs: quiet[int((b0-0.5)*16000):int((b1+1)*16000)]=False
noise=room[quiet]
for p in sorted(glob.glob(S+'/syn/*.pcm')):
    t=np.fromfile(p,np.int16)
    if len(t)<4000: continue
    for g in (0.03,0.08,0.2):
        st=rng.integers(0,len(noise)-16000*5); bg=noise[st:st+16000*5].astype(float)
        clip=bg.copy(); o=16000*2; clip[o:o+len(t)]+=t*g
        X,T=stream(np.clip(clip,-32768,32767).astype(np.int16))
        b1=(o+len(t))/16000; y=np.zeros(len(T),np.int8); y[(T>=2.2)&(T<=b1+0.8)]=-1; y[(T>=b1-0.25)&(T<=b1+0.4)]=1
        add('syn',X,y)
print('syn done')
for k,a in radio.items():
    X,T=stream(a); add('radio_'+k,X,np.zeros(len(X),np.int8))
print('radio done')
np.savez_compressed(S+'/ds.npz',anch_run2=np.array([a for a,_ in anchors['run2']]),**{k:np.concatenate(v) for k,v in out.items()})
for k,v in out.items():
    if k.endswith('_y'): c=np.concatenate(v); print(k,len(c),'pos',(c==1).sum())
