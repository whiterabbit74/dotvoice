import sys, numpy as np, torch, torch.nn as nn, wave, glob
import os; S=os.environ.get('WAKE_DATA',os.path.expanduser('~/Work/dot2-wake-data')); sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from feat import embs, windows, stock, wtime, W; from raw9 import load9, fw16
FINAL = len(sys.argv)>1 and sys.argv[1]=='final'
torch.manual_seed(0); np.random.seed(0)
d=np.load(S+'/ds.npz')
VAL_RADIO=('vesti','kroq')
tr_keys=['run1','run1_mix','syn','talkA']+[k[:-2] for k in d.files if k.startswith('radio_') and k.endswith('_X') and not any(v in k for v in VAL_RADIO)]
if FINAL: tr_keys+=['run2','run2_mix','talkB']+[f'radio_{k}' for k in VAL_RADIO]
X=np.concatenate([d[k+'_X'] for k in tr_keys]).astype(np.float32); y=np.concatenate([d[k+'_y'] for k in tr_keys])
m=y>=0; X,y=X[m],y[m].astype(np.float32); print('train',len(y),'pos',int(y.sum()))
class LN(nn.Module):
    def __init__(s,n): super().__init__(); s.weight=nn.Parameter(torch.ones(n)); s.bias=nn.Parameter(torch.zeros(n))
    def forward(s,h): mu=h.mean(-1,keepdim=True); v=((h-mu)**2).mean(-1,keepdim=True); return (h-mu)/torch.sqrt(v+1e-5)*s.weight+s.bias
class Net(nn.Module):
    def __init__(s):
        super().__init__(); s.l1=nn.Linear(1536,128); s.n1=LN(128); s.l2=nn.Linear(128,128); s.n2=LN(128); s.l3=nn.Linear(128,1)
    def forward(s,x):
        h=torch.relu(s.n1(s.l1(x.reshape(x.shape[0],-1)))); h=torch.relu(s.n2(s.l2(h))); return torch.sigmoid(s.l3(h))
net=Net()
with torch.no_grad():
    for mod,p in ((net.l1,'1'),(net.l2,'4'),(net.l3,'7')): mod.weight.copy_(torch.tensor(W[f'model.{p}.weight'])); mod.bias.copy_(torch.tensor(W[f'model.{p}.bias']))
    for mod,p in ((net.n1,'2'),(net.n2,'5')): mod.weight.copy_(torch.tensor(W[f'model.{p}.weight'])); mod.bias.copy_(torch.tensor(W[f'model.{p}.bias']))
Xt=torch.tensor(X); yt=torch.tensor(y)
wpos=(len(y)-y.sum())/max(y.sum(),1)*0.2
for p_ in list(net.l1.parameters())+list(net.n1.parameters()): p_.requires_grad=False
ref=[p_.detach().clone() for p_ in net.parameters()]
opt=torch.optim.Adam([p_ for p_ in net.parameters() if p_.requires_grad],lr=3e-4)
with torch.no_grad(): p_stock=torch.tensor(stock(X)[0])
for ep in range(8):
    perm=torch.randperm(len(yt)); tot=0
    for i in range(0,len(perm),512):
        b=perm[i:i+512]; p=net(Xt[b])[:,0].clamp(1e-6,1-1e-6)
        w=torch.where(yt[b]>0.5,torch.tensor(float(wpos)),torch.tensor(1.0))
        loss=-(w*(yt[b]*torch.log(p)+(1-yt[b])*torch.log(1-p))).mean()
        # stay close to the stock model: on negatives never score above what stock scored
        neg=yt[b]<0.5; loss=loss+3*torch.relu(p[neg]-p_stock[b][neg]).mean()
        loss=loss+1e-3*sum(((a-r)**2).sum() for a,r in zip(net.parameters(),ref))
        opt.zero_grad(); loss.backward(); opt.step(); tot+=loss.item()*len(b)
    print('ep',ep,round(tot/len(yt),4))
net.eval()
def score_new(X):
    with torch.no_grad(): return net(torch.tensor(X.astype(np.float32)))[:,0].numpy()
def stream(a): E,pl=embs(a); X=windows(E); return X,np.array([wtime(j,pl) for j in range(len(X))])
def events(s,T,thr,nf=2):
    ev=[]; run=0
    for i,v in enumerate(s):
        run=run+1 if v>=thr else 0
        if run==nf and (not ev or T[i]-ev[-1]>2.0): ev.append(T[i])
    return ev
# validation: run2 ch6 @24 dB (as the device hears it), anchors from build log
anch=list(d['anch_run2'])
v=load9(S+'/run2.raw'); Xv,Tv=stream(fw16(v[:,6],24))
def rd(p): w=wave.open(p); return np.frombuffer(w.readframes(w.getnframes()),np.int16)
negs=[stream(rd(S+f'/neg/{k}.wav')) for k in VAL_RADIO]
talk=Tv>137.5
models={'стандарт (с проверяльщиком)':lambda X: stock(X.astype(np.float32))[2],'стандарт без проверяльщика':lambda X: stock(X.astype(np.float32))[0],'дообученная':score_new}
neg_hours=(sum(len(T) for _,T in negs)+talk.sum())*0.08/3600
print(f'проверка: {len(anch)} попыток из второй записи; «не то»: радио {VAL_RADIO} + твоя речь, всего {neg_hours*60:.1f} мин')
for name,f in models.items():
    sv=f(Xv); sn=[f(X) for X,_ in negs]
    print('==',name, ' макс по попыткам:', ' '.join(f"{sv[(Tv>=a-1)&(Tv<=a+0.8)].max():.2f}" for a in anch))
    for thr in (0.15,0.2,0.3,0.5,0.7,0.8,0.9,0.95,0.98,0.99):
        ev=events(sv,Tv,thr); hit=sum(any(a-1.6<=e<=a+0.8 for e in ev) for a in anch)
        fp=sum(len(events(s,T,thr)) for s,(X,T) in zip(sn,negs))+len(events(sv[talk],Tv[talk],thr))
        parts=[len(events(s,T,thr)) for s,(X,T) in zip(sn,negs)]+[len(events(sv[talk],Tv[talk],thr))]
        print(f'  порог {thr:.2f}: найдено {hit}/{len(anch)}, ложных {fp} ({fp/neg_hours:.1f}/час) радио/речь={parts}')
if FINAL or "export" in sys.argv:
    net.eval(); dummy=torch.zeros(1,16,96)
    torch.onnx.export(net,dummy,S+'/hey_jarvis_dot2.onnx',input_names=['x.1'],output_names=['score'],opset_version=13,dynamo=False)
    import onnx; m=onnx.load(S+'/hey_jarvis_dot2.onnx')
    for n in m.graph.node: n.output[:]=['53' if o=='score' else o for o in n.output]
    m.graph.output[0].name='53'; onnx.checker.check_model(m); onnx.save(m,S+'/hey_jarvis_dot2.onnx')
    print('exported')
