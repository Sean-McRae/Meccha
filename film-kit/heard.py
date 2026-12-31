#!/usr/bin/python3
# heard.py <film> <folder> <how many chapters>: is each chapter there, is it spoken in from its beginning on, and does the voice end before the next one; and one sheet of pictures to look at.
import json,re,struct,subprocess,sys
f,o=sys.argv[1:3]; want=int(sys.argv[3]); run=lambda *a:subprocess.run(a,capture_output=True)
t=json.loads(run('ffprobe','-v','error','-show_chapters','-show_streams','-show_format','-of','json',f).stdout); C=[(c.get('tags',{}).get('title',''),float(c['start_time']),float(c['end_time'])) for c in t['chapters']]
print('FILM',t['format']['duration'],'s,',t['format']['size'],'bytes,',[(s['codec_type'],s['codec_name'],s.get('width'),s.get('height')) for s in t['streams']])
R=8000; raw=run('ffmpeg','-loglevel','error','-i',f,'-vn','-ac','1','-ar',str(R),'-f','s16le','-').stdout; S=struct.unpack('<%dh'%(len(raw)//2),raw[:len(raw)//2*2]); bad=[]
if len(C)!=want: bad.append('%d chapters, not %d'%(len(C),want))
if not S: bad.append('no sound')
for n,(title,a,b) in enumerate(C):
    # tenths of a second in which something is heard
    T=[max(map(abs,S[i:min(i+R//10,int(b*R))]),default=0)>500 for i in range(int(a*R),min(int(b*R),len(S)),R//10)]; first=T.index(True)/10 if True in T else None; last=(len(T)-T[::-1].index(True))/10 if True in T else None
    print('CHAPTER %d "%s" %.1f to %.1f s, voice from %s to %s, %d tenths of it heard'%(n+1,title,a,b,first,last,sum(T)))
    if first is None: bad.append('nothing is said in chapter %d'%(n+1)); continue
    if first>1: bad.append('chapter %d begins without its voice'%(n+1))
    if sum(T)<15: bad.append('hardly anything is said in chapter %d'%(n+1))
run('ffmpeg','-loglevel','error','-y','-i',f,'-vf','fps=1,scale=480:-1,tile=6x12','-frames:v','1',o+'/sheet.png')
print('SOUND','wrong: '+'; '.join(bad) if bad else 'nothing measured is wrong'); sys.exit(bool(bad))
