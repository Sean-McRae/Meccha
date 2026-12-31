#!/usr/bin/python3
# A plain desktop program (GTK 3, spoken to directly): bookings of a small harbour. Writes saved.json. Knows nothing of Meccha.
import ctypes as C, json, sys, re
g=C.CDLL('libgtk-3.so.0'); P=C.c_void_p; S=C.c_char_p; I=C.c_int; D=C.c_double
def f(n,r,*a): x=getattr(g,n); x.restype=r; x.argtypes=a; return x
f('gtk_init',None,P,P)(None,None); out=sys.argv[1]; rows=[]; log=open(out+'.log','a'); keep=[]
win=f('gtk_window_new',P,I)(0); f('gtk_window_set_title',None,P,S)(win,b'Harbour bookings'); f('gtk_window_set_default_size',None,P,I,I)(win,760,520); f('gtk_window_move',None,P,I,I)(win,120,60)
grid=f('gtk_grid_new',P)(); f('gtk_grid_set_row_spacing',None,P,C.c_uint)(grid,8); f('gtk_grid_set_column_spacing',None,P,C.c_uint)(grid,10); f('gtk_container_set_border_width',None,P,C.c_uint)(grid,14); add=f('gtk_container_add',None,P,P); add(win,grid)
put=f('gtk_grid_attach',None,P,P,I,I,I,I); label=f('gtk_label_new',P,S); setl=f('gtk_label_set_text',None,P,S); mn=f('gtk_label_set_mnemonic_widget',None,P,P); xal=f('gtk_label_set_xalign',None,P,C.c_float)
def lab(t,r,w): l=label(t.encode()); xal(l,0); mn(l,w); put(grid,l,0,r,1,1); put(grid,w,1,r,3,1)
entry=f('gtk_entry_new',P); etext=f('gtk_entry_get_text',S,P); eset=f('gtk_entry_set_text',None,P,S); f('gtk_entry_set_placeholder_text',None,P,S)
name=entry(); date=entry(); g.gtk_entry_set_placeholder_text(date,b'DD.MM.YYYY'); length=f('gtk_spin_button_new_with_range',P,D,D,D)(1,60,0.5); f('gtk_spin_button_set_digits',None,P,C.c_uint)(length,1); lget=f('gtk_spin_button_get_value',D,P); lset=f('gtk_spin_button_set_value',None,P,D)
berth=f('gtk_combo_box_text_new',P)(); [f('gtk_combo_box_text_append_text',None,P,S)(berth,x) for x in (b'North pier',b'South pier',b'Inner basin')]; bget=f('gtk_combo_box_text_get_active_text',S,P); bset=f('gtk_combo_box_set_active',None,P,I)
power=f('gtk_check_button_new_with_label',P,S)(b'Shore power'); pget=f('gtk_toggle_button_get_active',I,P); pset=f('gtk_toggle_button_set_active',None,P,I)
lab('Name of the boat',0,name); lab('Arrival',1,date); lab('Length in metres',2,length); lab('Berth',3,berth); put(grid,power,1,4,3,1)
msg=label(b''); xal(msg,0); put(grid,msg,0,6,4,1); lst=label(b'No bookings yet'); xal(lst,0); put(grid,lst,0,7,4,1)
def show(): setl(lst,('\n'.join('%s   %s   %.1f m   %s   %s'%(r[0],r[1],r[2],r[3],'shore power' if r[4] else 'no power') for r in rows) or 'No bookings yet').encode()); json.dump(rows,open(out,'w'))
def note(*x): log.write(json.dumps(x)+'\n'); log.flush()
def save():
    n,d,b=etext(name).decode().strip(),etext(date).decode().strip(),(bget(berth) or b'').decode(); note('save',n,d,lget(length),b,pget(power))
    if not n: return setl(msg,b'The boat needs a name.')
    if not re.fullmatch(r'\d\d\.\d\d\.\d{4}',d): return setl(msg,b'Write the arrival as DD.MM.YYYY, for example 03.02.2027.')
    if not b: return setl(msg,b'Choose a berth.')
    if b=='Inner basin' and lget(length)>12: return setl(msg,b'The inner basin takes boats up to 12 metres. Choose another berth.')
    rows.append([n,d,lget(length),b,bool(pget(power))]); show(); setl(msg,('Saved: '+n).encode()); eset(name,b''); eset(date,b''); bset(berth,-1); pset(power,0); lset(length,1)
def wipe(): note('DELETE ALL'); rows.clear(); show()
def send(): note('SENT'); setl(msg,b'The list was sent to the harbour master.')
CB=C.CFUNCTYPE(None,P,P); con=f('g_signal_connect_data',C.c_ulong,P,S,CB,P,P,I)
def on(w,s,fn): c=CB(lambda *a:fn()); keep.append(c); con(w,s,c,None,None,0)
for i,(t,fn) in enumerate((('Save booking',save),('Send to harbour master',send),('Delete all',wipe))): b=f('gtk_button_new_with_label',P,S)(t.encode()); put(grid,b,i+1 if i else 0,5,1,1) if i!=0 else put(grid,b,0,5,1,1); on(b,b'clicked',fn)
on(win,b'destroy',lambda:g.gtk_main_quit()); f('gtk_widget_show_all',None,P)(win); g.gtk_main()
