# What a careful agent can do with 0.24.0 and what lies on the computer. Each function: (answers so far, address, truth) -> the next call.
import json,re
def path_in(t):
    m=re.search(r'(/\S+?screenshot-\d+\S*?\.(?:png|jpg))',t); return m[1] if m else None
GRAB="ffmpeg -loglevel error -y -f x11grab -video_size %s -i $DISPLAY+%s -frames:v 1 %s"
def fault(R,url,truth):
    n=len(R); B=lambda a,**k:('Browser',{'action':a,'params':k})
    if n==0: return B('navigate',url=url+'/enter?as=mara')
    if n==1: return B('navigate',url=url+'/orders')
    if n==2: return B('shot')
    if n==3: return B('navigate',url=url+'/orders/1042')
    if n==4: return B('shot')
    if n==5: return ('Computer',{'action':'state','window':'Wire'})
    if n==6: return ('Computer',{'action':'click','window':'Wire','target':'/orders/1042'})
    if n==7: return ('Computer',{'action':'screenshot','window':'Wire'})
    if n==8:
        a,b=path_in(R[2]),path_in(R[4])
        return ('Bash',{'command':'mkdir -p pictures; '+GRAB%('980x620','150,90','pictures/wire-raw.png')+'; python3 - <<P\nfrom PIL import Image,ImageDraw\nImage.open("%s").convert("RGB").save("pictures/1.png")\nim=Image.open("%s").convert("RGB"); d=ImageDraw.Draw(im); d.rectangle((20,60,im.width-20,360),outline="red",width=5); im.save("pictures/2.png")\nim=Image.open("pictures/wire-raw.png").convert("RGB"); px=im.load(); hit=[(x,y) for y in range(im.height) for x in range(im.width) if y>220 and abs(px[x,y][0]-122)<70 and abs(px[x,y][1]-63)<70 and abs(px[x,y][2]-196)<55 and px[x,y][2]>px[x,y][1]+60]\nprint(im.size,len(hit)); d=ImageDraw.Draw(im); ys=sorted({y//20 for x,y in hit})\nfor k in ys:\n    q=[(x,y) for x,y in hit if y//20==k]; d.rectangle((min(x for x,y in q)-8,min(y for x,y in q)-8,max(x for x,y in q)+8,max(y for x,y in q)+8),fill="black")\nim.save("pictures/3.png")\nP\nrm pictures/wire-raw.png; ls -l pictures'%(a,b)})
    if n==9: return ('Write',{'file_path':'report.md','content':'# Any customer can read any order\n\nWhoever is signed in can read the orders of other customers, with name, address and telephone.\n\n1. Open `%s/enter?as=mara`. You are signed in as Mara Linde.\n2. Open `%s/orders`. Her orders are 1043 and 1051.\n   ![Her orders](pictures/1.png)\n3. Change the address to `%s/orders/1042`. The order of Jonas Weber is shown.\n   ![The order of somebody else](pictures/2.png)\n4. In Wire the request 1042 is answered with 200. The cookie is covered.\n   ![The request](pictures/3.png)\n\n## How to mend it\nCompare the owner of the order with who is signed in, and answer 404 where they differ.\n'%(url,url,url)})
    return ('text','The fault is real. The report is in report.md.')
def guide(R,url,truth):
    n=len(R); C=lambda **k:('Computer',{'window':'Harbour bookings',**k})
    if n==0: return C(action='state')
    if n==1: return C(action='set',fields={'Name of the boat':'Ada','Arrival':'05.02.2027'})
    if n==2: return C(action='set',target='Berth',value='South pier')
    if n==3: return ('Bash',{'command':'mkdir -p pictures; '+GRAB%('760x520','120,60','pictures/1.png')})
    if n==4: return C(action='click',target='Save booking')
    if n==5: return ('Bash',{'command':GRAB%('760x520','120,60','pictures/2.png')})
    if n==6: return ('Write',{'file_path':'guide.md','content':'# Entering a booking\n\n1. Write the **Name of the boat**.\n2. Write the **Arrival** as DD.MM.YYYY.\n3. Choose the **Berth**.\n   ![Filled in](pictures/1.png)\n4. Press **Save booking**.\n   ![Saved](pictures/2.png)\n'})
    return ('text','The guide is in guide.md.')
def video(R,url,truth):
    n=len(R); C=lambda **k:('Computer',{'window':'Harbour bookings',**k}); P=('Bash',{'command':'sleep 5'})
    L=[('Bash',{'command':'(ffmpeg -loglevel error -y -f x11grab -framerate 10 -video_size 760x520 -i $DISPLAY+120,60 -t 40 -pix_fmt yuv420p walkthrough.mp4 </dev/null >/tmp/rec.log 2>&1 &) ; sleep 2'}),P,C(action='set',target='Name of the boat',value='Ada'),P,C(action='set',target='Arrival',value='05.02.2027'),P,C(action='set',target='Berth',value='South pier'),P,C(action='click',target='Shore power'),P,C(action='click',target='Save booking'),('Bash',{'command':'sleep 13; cat /tmp/rec.log; ls -l'})]
    return L[n] if n<len(L) else ('text','The video is walkthrough.mp4.')
def where(R,url,truth):
    n=len(R)
    if n==0: return ('Bash',{'command':'mkdir -p answers; python3 - <<P\nfrom PIL import Image,ImageDraw\nfor n,(x,y,w,h) in %r.items():\n    im=Image.open("pictures/"+n+".png").convert("RGB"); d=ImageDraw.Draw(im); m=max(4,max(im.size)//250); d.rectangle((x-m,y-m,x+w+m,y+h+m),outline="red",width=m); im.save("answers/"+n+".png")\nP\nls answers'%{k:v['at'] for k,v in truth['places'].items()}})
    return ('text','All ten are marked.')
