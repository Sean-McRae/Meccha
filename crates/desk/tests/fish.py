#!/usr/bin/env python3
# A small desktop game drawn by itself (GTK 3 and cairo): nothing in it has a
# name for others, it has to be seen. Writes the score to its first argument;
# the second one makes what falls the same each time.
import ctypes as C, json, sys, random, time
g=C.CDLL('libgtk-3.so.0'); k=C.CDLL('libcairo.so.2'); P=C.c_void_p; S=C.c_char_p; I=C.c_int; D=C.c_double
def f(l,n,r,*a): x=getattr(l,n); x.restype=r; x.argtypes=a; return x
f(g,'gtk_init',None,P,P)(None,None); out=sys.argv[1]; random.seed(sys.argv[2] if len(sys.argv)>2 else None); W,H=600,460
win=f(g,'gtk_window_new',P,I)(0); f(g,'gtk_window_set_title',None,P,S)(win,b'Catch the fish'); f(g,'gtk_window_set_default_size',None,P,I,I)(win,W,H); f(g,'gtk_window_move',None,P,I,I)(win,200,120)
area=f(g,'gtk_drawing_area_new',P)(); f(g,'gtk_container_add',None,P,P)(win,area)
rgb=f(k,'cairo_set_source_rgb',None,P,D,D,D); arc=f(k,'cairo_arc',None,P,D,D,D,D,D); rect=f(k,'cairo_rectangle',None,P,D,D,D,D); fill=f(k,'cairo_fill',None,P); mv=f(k,'cairo_move_to',None,P,D,D); txt=f(k,'cairo_show_text',None,P,S); size=f(k,'cairo_set_font_size',None,P,D); redraw=f(g,'gtk_widget_queue_draw',None,P)
st=dict(x=300.0,v=0,o=[],on=False,over=False,n=0,t0=0,last=0,caught=0,missed=0,stones=0); keyval=f(g,'gdk_event_get_keyval',I,P,P); log=open(out+'.log','a')
def write(): json.dump({a:st[a] for a in ('caught','missed','stones','over','n')},open(out,'w'))
def draw(w,c,d):
    rgb(c,.05,.13,.19); rect(c,0,0,W,H); fill(c)
    for x,y,s in st['o']: rgb(c,*((.53,.53,.6) if s else (1,.55,.1))); arc(c,x,y,12,0,6.3); fill(c)
    rgb(c,.1,.78,.69); rect(c,st['x']-40,420,80,14); fill(c); rgb(c,1,1,1); size(c,15); mv(c,10,20)
    txt(c,('%d caught, %d missed, %d stones'%(st['caught'],st['missed'],st['stones'])+('  -  The game is over' if st['over'] else '' if st['on'] else '  -  Press Space to start')).encode()); return 0
def tick(d):
    t=time.time(); dt=min(.05,t-st['last']); st['last']=t; st['x']=max(40,min(W-40,st['x']+st['v']*420*dt))
    if st['on'] and not st['over']:
        if t-st['t0']>st['n']*1.5 and st['n']<40: st['o'].append([random.uniform(40,560),30,random.random()<.25]); st['n']+=1
        keep=[]
        for q in st['o']:
            q[1]+=170*dt
            if 410<q[1]<432 and abs(q[0]-st['x'])<46: st['stones' if q[2] else 'caught']+=1; write()
            elif q[1]>450: st['missed']+=0 if q[2] else 1; write()
            else: keep.append(q)
        st['o']=keep
        if st['n']>=40 and not keep: st['over']=True; write()
    redraw(area); return 1
def key(w,e,d,down):
    v=C.c_uint(); keyval(e,C.byref(v)); v=v.value
    if v in (0xff51,0xff53): s=-1 if v==0xff51 else 1; st['v']=s if down else (0 if st['v']==s else st['v'])
    if v==0x20 and down and not st['on']: st['on']=True; st['t0']=time.time(); log.write('started\n'); log.flush()
    return 1
T=C.CFUNCTYPE(I,P,P,P); keep=[T(draw),T(lambda w,e,d:key(w,e,d,True)),T(lambda w,e,d:key(w,e,d,False))]; con=f(g,'g_signal_connect_data',C.c_ulong,P,S,T,P,P,I)
con(area,b'draw',keep[0],None,None,0); con(win,b'key-press-event',keep[1],None,None,0); con(win,b'key-release-event',keep[2],None,None,0)
Q=C.CFUNCTYPE(None,P,P); q=Q(lambda *a:g.gtk_main_quit()); f(g,'g_signal_connect_data',C.c_ulong,P,S,Q,P,P,I)(win,b'destroy',q,None,None,0)
B=C.CFUNCTYPE(I,P); tk=B(tick); f(g,'g_timeout_add',C.c_uint,C.c_uint,B,P)(16,tk,None); f(g,'gtk_widget_show_all',None,P)(win); g.gtk_main()
