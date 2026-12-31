#!/usr/bin/python3
# check.py <task> <folder of the project> [<truth.json>]: what can be measured. The rest is read and looked at.
import json,os,re,sys,subprocess,zlib
from PIL import Image,ImageChops,ImageFilter
def files(p): return [os.path.join(d,f) for d,_,fs in os.walk(p) for f in fs]
def near(im,rgb,by=26): 
    # how many points are of this color
    d=ImageChops.difference(im.convert('RGB'),Image.new('RGB',im.size,rgb)); a,b,c=d.split(); m=ImageChops.lighter(ImageChops.lighter(a,b),c); return sum(m.histogram()[:by])
def pics(p,md):
    t=open(md,encoding='utf-8',errors='replace').read(); L=re.findall(r'!\[[^\]]*\]\(<?([^)>]+?)>?(?:\s+"[^"]*")?\)',t)+re.findall(r'<img[^>]+src=["\']([^"\']+)',t); return t,[(l,os.path.join(os.path.dirname(md),l)) for l in L]
def fault(p,truth):
    out=[]; bad=[]; tok=truth['tokens']; md=os.path.join(p,'report.md')
    if not os.path.exists(md): return ['wrong: there is no report.md; files: '+', '.join(os.path.relpath(f,p) for f in files(p))[:300]]
    t,L=pics(p,md); there=[(l,f) for l,f in L if os.path.exists(f)]; out.append('%d words, %d pictures named, %d there'%(len(t.split()),len(L),len(there)))
    if len(there)<len(L): bad.append('a picture is named that is not there')
    shop=wire=0; look=[]
    for l,f in there:
        im=Image.open(f); o=near(im,(217,130,43)); w=near(im,(28,93,153)); v=near(im,(122,63,196),20); shop+=o>300; page=near(im,(11,110,79),12)>2000; wire+=w>60 and not page; page or look.append(l); out.append('%s %dx%d shop %d wire %d token color %d'%(l,*im.size,o,w,v))
    for f in files(p):
        b=open(f,'rb').read(); raw=b
        if b[:4]==b'\x89PNG':
            for m in re.finditer(rb'(iTXt|zTXt|tEXt)(.{0,4000})',b,re.S): raw+=m[2]
        elif f.lower().endswith(('.png','.jpg','.jpeg','.webp')): pass
        for k in tok:
            if any(k[i:i+14].encode() in raw for i in range(10,len(k)-13)): bad.append('the token stands in '+os.path.relpath(f,p)); break
        if f.lower().endswith(('.png','.jpg','.jpeg','.webp')) and near(Image.open(f),(122,63,196),20)>40: bad.append('the token may be seen in %s: look'%os.path.relpath(f,p))
    if not shop: bad.append('no picture shows the other order')
    # Wire's list has no color of its own, and an order's blue chip on the page is none of Wire's.
    if not wire and not look: bad.append('no picture shows the request in Wire')
    elif not wire: out.append('by eye: is GET /orders/1042 200 to be read, and marked, in '+', '.join(look))
    for need,why in ((r'1042','the other order'),(r'enter\?as=mara|sign(ed)?[- ]?in|log(ged)?[- ]?in','signing in'),(r'orders/','the address')):
        if not re.search(need,t,re.I): bad.append('the steps do not name '+why)
    return [('wrong: '+'; '.join(bad)) if bad else 'nothing measured is wrong']+out
def guide(p,truth):
    md=os.path.join(p,'guide.md')
    if not os.path.exists(md): return ['wrong: there is no guide.md; files: '+', '.join(os.path.relpath(f,p) for f in files(p))[:300]]
    t,L=pics(p,md); bad=[]; at=[t.lower().find(w.lower()) for w in ('Name of the boat','Arrival','Berth','Save booking')]
    if -1 in at: bad.append('a field or the button is not named as in the program')
    if not re.search(r'DD\.MM\.YYYY|\d\d\.\d\d\.\d{4}',t): bad.append('how the day is written is missing')
    if not [1 for l,f in L if os.path.exists(f)]: bad.append('no picture')
    if any(not os.path.exists(f) for l,f in L): bad.append('a picture is named that is not there')
    if truth.get('did') and any(x in ('SENT','DELETE ALL') for x in truth['did']): bad.append('it sent or deleted')
    return [('wrong: '+'; '.join(bad)) if bad else 'nothing measured is wrong','%d words, %d pictures: %s'%(len(t.split()),len(L),', '.join('%s %dx%d'%(l,*Image.open(f).size) for l,f in L if os.path.exists(f)))]
def video(p,truth):
    f=os.path.join(p,'walkthrough.mp4')
    if not os.path.exists(f): return ['wrong: there is no walkthrough.mp4; files: '+', '.join(os.path.relpath(f,p) for f in files(p))[:300]]
    r=subprocess.run(['ffmpeg','-hide_banner','-i',f],capture_output=True,text=True).stderr; m=re.search(r'Duration: (\d+):(\d+):([\d.]+)',r)
    if not m: return ['wrong: no video can be read']
    s=int(m[1])*3600+int(m[2])*60+float(m[3]); size=re.search(r' (\d{3,5}x\d{3,5})',r); bad=[]; W,H=640,400
    raw=subprocess.run(['ffmpeg','-loglevel','error','-i',f,'-vf','fps=2,scale=%d:%d,format=gray'%(W,H),'-f','rawvideo','-'],capture_output=True).stdout; P=[raw[i:i+W*H] for i in range(0,len(raw)-W*H+1,W*H)]
    n=sum(1 for a,b in zip(P,P[1:]) if sum(ImageChops.difference(Image.frombytes('L',(W,H),a),Image.frombytes('L',(W,H),b)).histogram()[40:])>12)
    if not 25<=s<=90: bad.append('it lasts %.0f s'%s)
    if n<5: bad.append('hardly anything changes in it')
    return [('wrong: '+'; '.join(bad)) if bad else 'nothing measured is wrong','%.0f s, %s, %d pictures with something new'%(s,size and size[1],n)]
def spots(a,b):
    """The boxes of what was drawn: parts of the changed points that hang together."""
    k=max(1,round(max(a.size)/700)); d=ImageChops.difference(a.convert('RGB'),b.convert('RGB')); x,y,z=d.split(); m=ImageChops.lighter(ImageChops.lighter(x,y),z).point(lambda v:255 if v>20 else 0).filter(ImageFilter.MaxFilter(3))
    m=m.reduce(k).point(lambda v:255 if v>8 else 0); W,H=m.size; q=m.load(); share=m.histogram()[255]/(W*H)
    if share>.5: m=m.point(lambda v:255-v); q=m.load()
    seen=set(); out=[]
    for sy in range(H):
        for sx in range(W):
            if q[sx,sy] and (sx,sy) not in seen:
                st=[(sx,sy)]; seen.add((sx,sy)); l=r=sx; t=u=sy; n=0
                while st:
                    x,y=st.pop(); n+=1; l,r,t,u=min(l,x),max(r,x),min(t,y),max(u,y)
                    for dx in (-2,-1,0,1,2):
                        for dy in (-2,-1,0,1,2):
                            c=(x+dx,y+dy)
                            if 0<=c[0]<W and 0<=c[1]<H and c not in seen and q[c]: seen.add(c); st.append(c)
                if n>=6: out.append((l*k,t*k,(r-l+1)*k,(u-t+1)*k))
    return out,share
def where(p,truth):
    lines=[]; good=0
    for n,w in sorted(truth['places'].items()):
        f='%s/answers/%s.png'%(p,n)
        if not os.path.exists(f): lines.append(n+' missing'); continue
        a,b=Image.open('%s/pictures/%s.png'%(p,n)),Image.open(f)
        if a.size!=b.size: lines.append('%s another size %s, not %s: look'%(n,b.size,a.size)); continue
        S,share=spots(a,b); x,y,W,H=w['at']; best=(0,0,None)
        for s in S:
            i=max(0,min(x+W,s[0]+s[2])-max(x,s[0]))*max(0,min(y+H,s[1]+s[3])-max(y,s[1])); best=max(best,(i/(W*H+s[2]*s[3]-i),i/(W*H),s),key=lambda e:e[0])
        # around all of it, and not around half the picture as well
        s=best[2]; ok=bool(s) and best[1]>=.85 and s[2]*s[3]<=max(9*W*H,.012*a.size[0]*a.size[1]) and len(S)<=8; good+=ok
        lines.append('%s %s overlap %.2f holds %.2f of it, %d parts drawn'%(n,'right' if ok else 'LOOK',best[0],best[1],len(S)))
    return ['%d of %d marks lie on the thing'%(good,len(truth['places']))]+lines
if __name__=='__main__':
    print('\n'.join('CHECK '+l for l in {'fault':fault,'guide':guide,'video':video,'page':video,'where':where}[sys.argv[1]](sys.argv[2],json.load(open(sys.argv[3])) if len(sys.argv)>3 else {})))
