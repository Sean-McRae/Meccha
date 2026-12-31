#!/bin/bash
# ci.sh <meccha> <folder for the results>: the video tasks on a machine of its own, once each: a light desktop program, a dark page. Fails when a measured thing is wrong.
set -u; K=$(cd "$(dirname "$0")" && pwd); all=0
export GETS=600
one(){ # <task> <folder> <chapters>
 local O=$2 W; mkdir -p "$O"; W=$(mktemp -d); cp "$K"/*.py "$K"/*.html "$K"/tasks.json "$W"/; cp "$M" "$W"/meccha
 export XDG_RUNTIME_DIR=$W/run; mkdir -p "$XDG_RUNTIME_DIR"; chmod 700 "$XDG_RUNTIME_DIR"
 ( cd /tmp && dbus-run-session -- /usr/bin/python3 "$W/run.py" "$W/meccha" "$1" 420 stand_new.py ) > "$O/all.txt" 2>&1
 python3 - "$O" <<'P'
import base64,io,sys,tarfile
o=sys.argv[1]; log=[]
for l in open(o+'/all.txt',errors='replace'):
    if l.startswith('FILES '): tarfile.open(fileobj=io.BytesIO(base64.b64decode(l[6:]))).extractall(o)
    else: log.append(l)
open(o+'/log.txt','w').writelines(log)
P
 rm -f "$O/all.txt"; echo "==== $1"; cat "$O/log.txt"; local F=$O/work/walkthrough.mp4; [ -f "$F" ] || { echo "SOUND wrong: no film"; all=1; return; }
 python3 "$K/heard.py" "$F" "$O" "$3" || all=1
 grep -oh 'Spoken by [^.]*\.' "$O/log.txt" | sort -u; grep -q 'Spoken by Everly\.' "$O/log.txt" || { echo "VOICE wrong: not Everly alone"; all=1; }
 grep -q '^CHECK nothing measured is wrong' "$O/log.txt" || all=1
}
M=$1; one video "$2/program" 7; one page "$2/page" 5; exit $all
