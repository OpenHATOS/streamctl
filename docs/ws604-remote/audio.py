import sys, wave, numpy as np
f=wave.open(sys.argv[1]); n=f.getnframes(); sr=f.getframerate()
x=np.frombuffer(f.readframes(n),dtype=np.int16).astype(float)
w=int(sr*0.1); rms=[np.sqrt(np.mean(x[i:i+w]**2)) for i in range(0,len(x)-w,w)]
base=np.median(rms)
print(f"{sys.argv[1]}: {n/sr:.1f}s, median rms {base:.0f}, peak rms {max(rms):.0f}")
print("windows >3x median:", [(round(i*0.1,1),int(r)) for i,r in enumerate(rms) if r>3*max(base,20)])
