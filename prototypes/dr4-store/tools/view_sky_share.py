# Which of ESA's DR4 files hold a star that a given view shows? Uses the app's DR3 cache (G < 15.2), so a lower bound.
import numpy as np,os,re,sys
fs={}
for l in open(sys.argv[2]):
    if '.parquet' in l:
        p,b=l.split();r=re.search(r'region=(\w+)',p)[1];x=int(r[0],16)
        for c in r[1:]:x=x*4+int(c)
        k=(x<<(59-2*(len(r)-1)));fs[k]=fs.get(k,0)+int(b)
st=np.array(sorted(fs),'u8');by=np.array([fs[k] for k in sorted(fs)],float)
dt=np.dtype([('id','<u8'),('p','<f4',3),('d','<f4'),('e','<f4'),('M','<f4'),('G','<f4'),('c','<f4'),('l','u1')])
A=np.concatenate([np.fromfile(e.path,dt,offset=8) for e in os.scandir(sys.argv[1]) if e.name.endswith('.bin')])
F=np.searchsorted(st,A['id'],'right')-1;P=A['p'];M=A['M']
print('camera, limit, field: share of regions, GB of columns to stream, visible stars')
for nm,cam in(('Sun',(0,0,0)),('300 pc out',(300,0,0)),('1 kpc above plane',(0,0,1000)),('3 kpc above plane',(0,0,3000)),('5 kpc towards centre',(5000,0,0))):
    v=P-np.array(cam,'f4');d=np.linalg.norm(v,axis=1).clip(1e-3);m=M+5*np.log10(d/10)
    look=np.array((1,0,0),'f4') if cam[2]==0 else np.array((0,0,-1),'f4');inn=v@look/d>np.cos(np.radians(30))
    for lim in(9,11,13):
        for fov,s in(('60deg',inn),('all',np.ones(len(d),bool))):
            h=np.unique(F[(m<lim)&s]);print(f'{nm:21} {lim:>2} {fov:5} {len(h)/len(st)*100:5.1f}% {by[h].sum()*.16/1e9:6.1f} GB {int(((m<lim)&s).sum()):>9,}')
