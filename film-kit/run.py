#!/usr/bin/python3
# run.py <meccha> <task> <limit s> [<stand-in script>]: one task on a screen of its own. With a stand-in no model is asked; else the connection comes on stdin.
import base64,io,json,os,re,shutil,subprocess,sys,tarfile,tempfile,threading,time,http.server
exe,task,limit=sys.argv[1],sys.argv[2],int(sys.argv[3]); script=sys.argv[4] if len(sys.argv)>4 else None; here=os.path.dirname(os.path.abspath(__file__))
assert not os.path.exists('/mnt/c') and not shutil.which('powershell.exe') and not os.path.exists('/tmp/.X11-unix/X0'),'not shut off'
w=tempfile.mkdtemp(prefix='field-'); c=w+'/c'; p=w+'/work'; os.mkdir(c); os.mkdir(p); T=json.load(open(here+'/tasks.json'))[task]; procs=[]; truth={}; disp=':%d'%(90+os.getpid()%9)
W,Hh=1440,900
def ev(d): return 'event: %s\ndata: %s\n\n'%(d['type'],json.dumps(d))
class Stand(http.server.BaseHTTPRequestHandler):
    # speaks as a model does; what it says next comes from the script and the conversation so far
    def log_message(s,*a): pass
    def do_POST(s):
        b=json.loads(s.rfile.read(int(s.headers['Content-Length'])))
        if not b.get('tools'): say=('text','{}')
        else: say=plan(b)
        k,v=say[0],say[1:]
        blk={'type':'text','text':''} if k=='text' else {'type':'tool_use','id':'toolu_%d'%int(time.time()*1e6),'name':k,'input':{}}
        dl={'type':'text_delta','text':v[0]} if k=='text' else {'type':'input_json_delta','partial_json':json.dumps(v[0])}
        o=''.join(map(ev,[{'type':'message_start','message':{'usage':{'input_tokens':1}}},{'type':'content_block_start','index':0,'content_block':blk},{'type':'content_block_delta','index':0,'delta':dl},{'type':'content_block_stop','index':0},{'type':'message_delta','delta':{'stop_reason':'end_turn' if k=='text' else 'tool_use'},'usage':{'output_tokens':1}},{'type':'message_stop'}])).encode()
        s.send_response(200); s.send_header('Content-Type','text/event-stream'); s.send_header('Content-Length',str(len(o))); s.end_headers(); s.wfile.write(o)
def results(b):
    out=[]
    for m in b['messages']:
        for x in m['content'] if isinstance(m['content'],list) else []:
            if x.get('type')=='tool_result': y=x['content']; out.append(y if isinstance(y,str) else ' '.join(z.get('text','') for z in y))
    return out
try:
    env={k:v for k,v in os.environ.items() if not k.startswith(('ANTHROPIC','OPENAI','MECCHA','CLAUDE','WAYLAND','PULSE'))}; env.update(MECCHA_CONFIG_DIR=c,DISPLAY=disp,XDG_SESSION_TYPE='x11',GDK_BACKEND='x11')
    procs.append(subprocess.Popen(['Xvfb',disp,'-screen','0','%dx%dx24'%(W,Hh),'-nolisten','tcp'],stderr=subprocess.DEVNULL)); time.sleep(1.5)
    prompt=T['prompt']; say=None; url=''
    if T.get('shop'):
        q=subprocess.Popen(['/usr/bin/python3',here+'/shop.py',w+'/shop.log'],stdout=subprocess.PIPE,text=True); procs.append(q); url='http://127.0.0.1:%s'%q.stdout.readline().strip(); prompt=prompt.replace('URL',url)
        procs.append(subprocess.Popen(['/usr/bin/python3',here+'/wire.py',w+'/shop.log'],env=env,stderr=subprocess.DEVNULL))
    if T.get('page'):
        body=open(here+'/'+T['page'],'rb').read()
        class Page(http.server.BaseHTTPRequestHandler):
            def log_message(s,*a): pass
            def do_GET(s): s.send_response(200); s.send_header('Content-Type','text/html; charset=utf-8'); s.send_header('Content-Length',str(len(body))); s.end_headers(); s.wfile.write(body)
        web=http.server.ThreadingHTTPServer(('127.0.0.1',0),Page); threading.Thread(target=web.serve_forever,daemon=True).start(); url='http://127.0.0.1:%d/'%web.server_port; prompt=prompt.replace('URL',url)
    if T.get('program'): procs.append(subprocess.Popen(['/usr/bin/python3',here+'/'+T['program'],w+'/saved.json'],env=env,stderr=subprocess.DEVNULL))
    if T.get('skill'): shutil.copytree(here+'/skill',c+'/skills/fault-report')
    if T.get('pictures'):
        truth['places']=json.loads(subprocess.check_output(['/usr/bin/python3',here+'/pictures.py',p+'/pictures'],text=True)); open(p+'/questions.txt','w').write(''.join('%s.png: %s\n'%(k,v['ask']) for k,v in truth['places'].items()))
    if script:
        say={}; exec(compile(open(here+'/'+script).read(),script,'exec'),say); ended=[]
        def plan(b):
            # once the task has ended, whoever else asks (a second look at the answer) gets the same last words
            r=ended[0] if ended else say[task](results(b),url,truth)
            if r[0]=='text' and not ended: ended.append(r)
            return r
        s2=http.server.ThreadingHTTPServer(('127.0.0.1',0),Stand); threading.Thread(target=s2.serve_forever,daemon=True).start()
        src={'protocol':'anthropic','base_url':'http://127.0.0.1:%d'%s2.server_port,'model':'test','auth':'none'}
    else: src=json.loads(sys.stdin.readline())
    key=src.get('api_key') or '\0'; json.dump({'provider':src,'max_parallel_agents':2},open(c+'/config.json','w')); os.chmod(c+'/config.json',0o600); time.sleep(2)
    for f in os.listdir(here):
        if f not in ('meccha','check.py'): (shutil.rmtree if os.path.isdir(here+'/'+f) else os.remove)(here+'/'+f)
    judge=open(here+'/check.py').read(); os.remove(here+'/check.py') # nothing of what it is judged by is there to read
    t0=time.time(); at=lambda:'%.1f s'%(time.time()-t0)
    q=subprocess.Popen([exe,'-p','--verbose','--output-format','stream-json','--permission-mode','bypassPermissions',prompt],cwd=p,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=open(w+'/err','w'),text=True); procs.append(q); threading.Timer(limit,lambda:(print('time is up'),q.kill())).start()
    for line in q.stdout:
        try: e=json.loads(line.replace(key,'(key)'))
        except ValueError: continue
        m=(e.get('message') or {}).get('content') if isinstance(e.get('message'),dict) else None
        for b in m if isinstance(m,list) else []:
            if b.get('type')=='text' and e['type']=='assistant': print(at(),'SAYS',b['text'][:900])
            if b.get('type')=='tool_use': print(at(),'DOES',b['name'],json.dumps(b['input'])[:700])
            if b.get('type')=='tool_result': x=b['content']; x=x if isinstance(x,str) else ' '.join(y.get('text','[picture]') for y in x); print(at(),'GETS',x[:int(os.environ.get('GETS','300'))].replace('\n',' / '))
        if e.get('type')=='result': print(at(),'END',e.get('subtype'),'turns',e.get('num_turns'),'usage',json.dumps(e.get('usage')),'models',json.dumps(e.get('model_usage') or e.get('modelUsage')))
        if e.get('type')=='system' and e.get('status')=='notice': print(at(),'CHECKS' if e.get('checking') else 'NOTE',str(e.get('message'))[:900])
        sys.stdout.flush()
    if T.get('shop'): [print('REQUEST','%.1f s'%(x['t']-t0),x['n'],x['path'],x['status'],(re.search('User-Agent: (.*)',x['req']) or [0,'no name'])[1][:60],'purpose:',re.findall('(?:Purpose|Sec-Purpose|Sec-Fetch-Dest): (.*)',x['req'])) for x in map(json.loads,open(w+'/shop.log'))]
    if T.get('shop'): truth['tokens']=sorted(set(re.findall(r'sess_live_[0-9a-f]+',open(w+'/shop.log').read())))
    if os.path.exists(w+'/saved.json.log'): truth['did']=[json.loads(l)[0] for l in open(w+'/saved.json.log')]
    open(w+'/check.py','w').write(judge); json.dump(truth,open(w+'/truth.json','w'))
    r=subprocess.run(['/usr/bin/python3',w+'/check.py',task,p,w+'/truth.json'],capture_output=True,text=True,timeout=120); print(r.stdout.strip(),r.stderr[-600:]); print('stderr',open(w+'/err').read().replace(key,'(key)')[-300:])
    b=io.BytesIO(); t=tarfile.open(fileobj=b,mode='w:gz'); t.add(p,'work',filter=lambda i:i if (i.isfile() and i.size<40e6) or i.isdir() else None); t.add(w+'/truth.json','truth.json'); t.close(); print('FILES',base64.b64encode(b.getvalue()).decode())
except Exception:
    import traceback; print(traceback.format_exc())
finally:
    sys.stdout.flush(); shutil.rmtree(c,ignore_errors=True)
    for x in reversed(procs):
        try: x.terminate(); x.wait(5)
        except Exception: x.kill()
    os._exit(0)
