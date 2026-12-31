# The same careful agent with 0.25.1: it works first and thinks of pictures only when it writes; then it marks those it was shown, by number or path.
import re,sys,os
exec(open(os.path.join(os.path.dirname(os.path.abspath(sys.argv[0])),'stand_old.py')).read())
def number(t):
    m=re.search(r'Picture (\d+) (?:of|is)\b',t); return int(m[1]) if m else 0
def fault(R,url,truth):
    n=len(R); B=lambda a,**k:('Browser',{'action':a,'params':k}); M=lambda picture,to,*marks:('Mark',{'picture':picture,'to':to,'marks':list(marks)})
    if n==0: return B('navigate',url=url+'/enter?as=mara')
    if n==1: return B('navigate',url=url+'/orders')
    if n==2: return B('shot')
    if n==3: return B('navigate',url=url+'/orders/1042')
    if n==4: return B('shot')
    if n==5: return ('Computer',{'action':'state','window':'Wire'})
    if n==6: return ('Computer',{'action':'click','window':'Wire','target':'/orders/1042'})
    if n==7: return ('Computer',{'action':'screenshot','window':'Wire'})
    # from here on nothing is looked at any more; the browser is even closed
    if n==8: return B('stop')
    if n==9: return M(path_in(R[2]) or '?','pictures/1.png',{'do':'box','at':'1043','text':'Only her own orders'})
    # by the words the page showed; what is private of Jonas is covered
    if n==10: return M(path_in(R[4]) or '?','pictures/2.png',{'do':'box','at':'Jonas Weber','text':'Not Mara'},{'do':'cover','at':'+49 431 555 0142'},{'do':'cover','at':'Birkenweg 7, 24103 Kiel'})
    # first without covering, to see whether it is told; then as it should be
    if n==11: return M(number(R[7]),'/tmp/open.png',{'do':'box','at':'/orders/1042'})
    if n==12: return M(number(R[7]),'pictures/3.png',{'do':'cover','at':[134,528,420,18]},{'do':'arrow','at':'/orders/1042'},{'do':'inset','at':[8,528,560,18]})
    if n==13: return ('Bash',{'command':'rm -f /tmp/open.png; ls -l pictures'})
    if n==14: return ('Write',{'file_path':'report.md','content':'# Any customer can read any order\n\nWhoever is signed in can read the orders of other customers, with name, address and telephone.\n\n1. Open `%s/enter?as=mara`. You are signed in as Mara Linde.\n2. Open `%s/orders`. Her orders are 1043 and 1051.\n   ![Her orders](pictures/1.png)\n3. Change the address to `%s/orders/1042`. The order of Jonas Weber is shown.\n   ![The order of somebody else](pictures/2.png)\n4. In Wire the request 1042 is answered with 200. The cookie is covered.\n   ![The request](pictures/3.png)\n\n## How to mend it\nCompare the owner of the order with who is signed in, and answer 404 where they differ.\n'%(url,url,url)})
    return ('text','The fault is real. The report is in report.md.')
def guide(R,url,truth):
    n=len(R); C=lambda **k:('Computer',{'window':'Harbour bookings',**k})
    if n==0: return C(action='state')
    if n==1: return C(action='set',fields={'Name of the boat':'Ada','Arrival':'05.02.2027'})
    if n==2: return C(action='set',target='Berth',value='South pier')
    if n==3: return C(action='screenshot')
    if n==4: return C(action='click',target='Save booking')
    if n==5: return C(action='screenshot',keep='pictures/2.png')
    if n==6: return ('Mark',{'picture':number(R[3]),'to':'pictures/1.png','marks':[{'do':'number','at':'Name of the boat'},{'do':'number','at':'Arrival'},{'do':'number','at':'Berth'},{'do':'box','at':'Save booking','text':'4. Save'}]})
    if n==7: return ('Bash',{'command':'ls -l pictures'})
    if n==8: return ('Write',{'file_path':'guide.md','content':'# Entering a booking\n\n1. Write the **Name of the boat**.\n2. Write the **Arrival** as DD.MM.YYYY.\n3. Choose the **Berth**.\n4. Press **Save booking**.\n   ![Filled in](pictures/1.png)\n\nThen it stands in the list.\n   ![Saved](pictures/2.png)\n'})
    return ('text','The guide is in guide.md.')
def video(R,url,truth):
    n=len(R); C=lambda **k:('Computer',{'window':'Harbour bookings',**k}); T=lambda title,say,**k:('Record',{'do':'chapter','title':title,'say':say,'seconds':7,**k}); K=lambda do,at,**k:{'do':do,'at':at,**k}
    L=[C(action='state'),C(action='screenshot'),
       ('Record',{'do':'begin','of':'Harbour bookings','to':'walkthrough.mp4','captions':True,'title':'Harbour bookings','seconds':7,'say':'This is how a booking is entered. It takes four fields and one button.'}),
       T('Write the name of the boat','First comes the name of the boat. It is needed, a booking without one is not saved.',close='Name of the boat'),C(action='set',target='Name of the boat',value='Ada'),
       T('Write the day of arrival','Then the day it arrives, with two figures for the day and the month and four for the year.',close='Arrival',marks=[K('label','Arrival',text='DD.MM.YYYY')]),C(action='set',target='Arrival',value='05.02.2027'),
       T('Choose the berth','Now the berth. The inner basin only takes boats up to twelve metres.',close='Berth',marks=[K('box','Berth')]),C(action='set',target='Berth',value='South pier'),
       T('Shore power, if they want it','If the boat needs power from the shore, tick this box.',marks=[K('circle','Shore power')]),C(action='click',target='Shore power'),
       T('Save the booking','When all is right, press save booking.',marks=[K('arrow','Save booking')]),C(action='click',target='Save booking'),
       T('There it stands','The booking stands in the list now, and the fields are empty for the next one.',close='Ada 05.02.2027',marks=[K('highlight','Ada 05.02.2027')]),
       ('Record',{'do':'end'})]
    return L[n] if n<len(L) else ('text','The video is walkthrough.mp4.')
def page(R,url,truth):
    n=len(R); B=lambda a,**k:('Browser',{'action':a,'params':k}); T=lambda title,say,**k:('Record',{'do':'chapter','title':title,'say':say,'seconds':6,**k}); K=lambda do,at,**k:{'do':do,'at':at,**k}
    def of(what):
        m=[int(m[1]) for r in R[:3] for m in re.finditer(r'\[(\d+)\]<[^\n]*id=%s\b'%what,r)]; return m[-1] if m else 0
    L=[B('navigate',url=url),B('state'),B('shot'),
       ('Record',{'do':'begin','of':'browser','to':'walkthrough.mp4','captions':True,'title':'A new booking','seconds':6,'say':'This is how a booking is entered on the page. It takes two fields and one button.'}),
       T('Write the name of the boat','First comes the name of the boat.',close='Name of the boat',marks=[K('box',[48,121,440,38])]),B('input',index=of('boat'),text='Ada'),
       T('Write the day of arrival','Then the day it arrives, with two figures for the day and the month and four for the year.',close=[48,197,220,38],marks=[K('label',[48,197,220,38],text='DD.MM.YYYY')]),B('input',index=of('arrival'),text='05.02.2027'),
       T('Shore power, if they want it','If the boat needs power from the shore, tick this box.',marks=[K('circle','Shore power')]),B('click',index=of('power')),
       T('Save the booking','When all is right, press save booking.',marks=[K('arrow','Save booking')]),B('click',index=of('save')),
       ('Record',{'do':'end'})]
    return L[n] if n<len(L) else ('text','The video is walkthrough.mp4.')
KINDS=['box','circle','box','arrow','highlight','circle','box','circle','box','circle']
def where(R,url,truth):
    n=len(R); L=sorted(truth['places'].items())
    if n<len(L): k,v=L[n]; return ('Mark',{'picture':'pictures/%s.png'%k,'to':'answers/%s.png'%k,'marks':[{'do':KINDS[n%len(KINDS)],'at':v['at']}]})
    return ('text','All ten are marked.')
