//! Pages that are hard to work with, each gone through with the calls an
//! ordinary model makes: what it costs in calls, and that it gets there.

use super::tests::{serve, Agent};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

/// An agent whose calls are counted and shown.
struct Counted {
    a: Agent,
    calls: AtomicUsize,
}

impl Counted {
    async fn on(pages: &[(&str, &str)]) -> Option<Counted> {
        Some(Counted { a: Agent::on(pages).await?, calls: AtomicUsize::new(0) })
    }

    async fn call(&self, action: &str, params: Value) -> String {
        let n = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let at = std::time::Instant::now();
        let r = self.a.call(action, params.clone()).await;
        println!("--- {n}. {action} {params} ({} ms){}\n{}", at.elapsed().as_millis(), if r.is_error { " FAILED" } else { "" }, r.output);
        r.output
    }

    async fn go(&self, path: &str) -> String {
        self.call("navigate", json!({"url": format!("{}{path}", self.a.base)})).await
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

// Three pages that keep what was given, a field the browser itself refuses,
// one the page refuses, and an answer at the end that leads back to the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_over_several_pages_with_errors() {
    let keep = "<script>const keep=()=>document.querySelectorAll('input,select').forEach(e=>sessionStorage[e.id]=e.type=='checkbox'?e.checked:e.value);\
                document.querySelectorAll('input,select').forEach(e=>{if(sessionStorage[e.id]&&e.type!='checkbox')e.value=sessionStorage[e.id]});\
                const next=(e,to)=>{e.preventDefault();keep();setTimeout(()=>location=to,150)}</script>";
    let one = format!(
        "<h1>Apply: 1 of 3</h1><p id=w role=alert></p><form onsubmit=\"next(event,'/two')\"><label>Name <input id=name required></label>\
         <label>Email <input id=email type=email required></label><label>Country <select id=country required><option value=''>Choose<option>Chile<option>Peru</select></label><button>Next</button></form>{keep}\
         <script>if(sessionStorage.taken)w.textContent='This email is already used. Give another one.'</script>"
    );
    let two = format!(
        "<h1>Apply: 2 of 3</h1><form novalidate onsubmit=\"if(/^\\d{{3}} \\d{{4}}$/.test(phone.value))next(event,'/three');else{{event.preventDefault();bad.textContent='Phone looks like 555 0100';phone.setAttribute('aria-invalid','true')}}\">\
         <label>Start <input id=start type=date></label><label>Phone <input id=phone></label><p id=bad></p><button>Next</button></form>{keep}"
    );
    let three = format!(
        "<h1>Apply: 3 of 3</h1><p id=given></p><form onsubmit=\"event.preventDefault();if(sessionStorage.email=='ada@example.com'){{sessionStorage.taken=1;location='/one'}}else document.body.innerHTML='<h1>Received</h1>'+given.textContent\">\
         <label><input type=checkbox id=agree required> I agree</label><button>Send application</button></form>{keep}<script>given.textContent=['name','email','country','start','phone'].map(k=>sessionStorage[k]).join(' / ')</script>"
    );
    let Some(c) = Counted::on(&[("/one", &one), ("/two", &two), ("/three", &three)]).await else { return };
    c.go("/one").await;
    // The browser's own refusal stands in no text of the page.
    let out = c.call("fill", json!({"fields": {"Name": "Ada", "Email": "ada.example.com"}, "submit": "Next"})).await;
    assert!(out.contains("Email") && out.contains("@"), "why it stayed is not told: {out}");
    let out = c.call("fill", json!({"fields": {"Email": "ada@example.com", "Country": "Peru"}, "submit": "Next"})).await;
    assert!(out.contains("2 of 3"), "{out}");
    let out = c.call("fill", json!({"fields": {"Start": "2027-03-01", "Phone": "5550100"}, "submit": "Next"})).await;
    assert!(out.contains("looks like 555 0100"), "{out}");
    let out = c.call("fill", json!({"fields": {"Phone": "555 0100"}, "submit": "Next"})).await;
    assert!(out.contains("3 of 3") && out.contains("Ada / ada@example.com / Peru / 2027-03-01 / 555 0100"), "{out}");
    let out = c.call("click", json!({"target": "Send application"})).await;
    assert!(out.contains("I agree"), "what is missing is not told: {out}");
    let out = c.call("fill", json!({"fields": {"I agree": true}, "submit": "Send application"})).await;
    assert!(out.contains("already used"), "{out}");
    c.call("fill", json!({"fields": {"Email": "ada@example.org"}, "submit": "Next"})).await;
    c.call("click", json!({"target": "Next"})).await;
    let out = c.call("fill", json!({"fields": {"I agree": true}, "submit": "Send application"})).await;
    assert!(out.contains("Received"), "{out}");
    let has = c.a.js("document.body.innerText").await;
    assert!(has.contains("ada@example.org"), "{has}");
    println!("form over several pages: {} calls", c.calls());
    c.a.stop().await;
}

/// A table that holds only the rows in view and fetches fifty more at a time.
const TABLE: &str = "<h1>Orders</h1><div id=box aria-label=Orders style='height:400px;overflow:auto;position:relative'><div id=all style='position:relative'></div></div><p id=o></p>\
<script>let have=50,busy=false;const H=30,draw=()=>{const f=Math.floor(box.scrollTop/H);all.style.height=have*H+'px';all.innerHTML='';\
for(let i=f;i<Math.min(have,f+15);i++){const r=document.createElement('div');r.style='position:absolute;height:30px;top:'+i*H+'px';r.innerHTML='<span>Order '+(1000+i)+' '+['paid','open'][i%2]+'</span> <button>Open</button>';\
r.querySelector('button').onclick=()=>{o.textContent='opened '+(1000+i)};all.append(r)}};\
box.onscroll=()=>{draw();if(!busy&&have<END&&box.scrollTop+400>have*H-200){busy=true;setTimeout(()=>{have+=50;busy=false;draw()},120)}};draw()</script>";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_table_that_loads_while_it_is_scrolled() {
    let table = TABLE.replace("END", "600");
    let Some(c) = Counted::on(&[("/", &table)]).await else { return };
    c.go("/").await;
    let out = c.call("find", json!({"query": "Order 1437"})).await;
    assert!(out.contains("scroll") && out.contains("until"), "how to go on is not told: {out}");
    let out = c.call("scroll", json!({"until": "Order 1437"})).await;
    assert!(out.contains("Order 1437"), "{out}");
    let out = c.call("click", json!({"target": "Open Order 1437"})).await;
    assert!(out.contains("opened 1437"), "{out}");
    println!("a table that loads: {} calls", c.calls());
    // What is not there: the end is said, with what was there last.
    let out = c.call("scroll", json!({"until": "Order 9999"})).await;
    assert!(out.contains("end") && out.contains("Order 1599"), "{out}");
    c.a.stop().await;
}

// Text, a selection and a tool bar that are only drawn; the keyboard goes to
// a field nobody sees, as such editors have it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_drawn_on_a_canvas() {
    let page = "<canvas id=c width=600 height=300 style='border:1px solid'></canvas><textarea id=k style='position:fixed;left:-900px'></textarea>\
<script>let t=[''],at=[0,0],bold=false;const g=c.getContext('2d');const draw=()=>{g.clearRect(0,0,600,300);g.fillStyle=bold?'#000':'#ccc';g.fillRect(10,10,60,26);g.fillStyle=bold?'#fff':'#000';g.font='16px sans-serif';g.fillText('Bold',22,28);g.fillStyle='#000';t.forEach((l,i)=>g.fillText(l,20,80+i*24))};\
c.onmousedown=e=>{e.preventDefault();k.focus();if(e.offsetY<40&&e.offsetX<80)bold=!bold;else at=[Math.min(t.length-1,Math.max(0,Math.floor((e.offsetY-62)/24))),1e9];at[1]=Math.min(at[1],t[at[0]].length);draw()};\
k.oninput=()=>{const v=k.value;k.value='';t[at[0]]=t[at[0]].slice(0,at[1])+v+t[at[0]].slice(at[1]);at[1]+=v.length;draw()};\
k.onkeydown=e=>{if(e.key=='Enter'){e.preventDefault();t.splice(at[0]+1,0,t[at[0]].slice(at[1]));t[at[0]]=t[at[0]].slice(0,at[1]);at=[at[0]+1,0];draw()}else if(e.key=='Backspace'){t[at[0]]=t[at[0]].slice(0,Math.max(0,at[1]-1))+t[at[0]].slice(at[1]);at[1]=Math.max(0,at[1]-1);draw()}};\
window.all=()=>JSON.stringify([t,bold]);draw();document.title='Editor';setInterval(()=>c.dataset.all=all(),50)</script>";
    let Some(c) = Counted::on(&[("/", page)]).await else { return };
    let out = c.go("/").await;
    assert!(out.contains("canvas"), "{out}");
    c.call("shot", json!({})).await;
    let steps = json!([
        {"action": "mouse_click", "x": 40, "y": 30},
        {"action": "mouse_click", "x": 200, "y": 90},
        {"action": "type", "text": "Dear Ines,"},
        {"action": "key_press", "key": "Enter"},
        {"action": "type", "text": "the lift is mended."}
    ]);
    c.call("batch", json!({"steps": steps})).await;
    // A mistake in the first line, seen in the picture and mended.
    let steps = json!([{"action": "mouse_click", "x": 200, "y": 88}, {"action": "key_press", "key": "Backspace"}, {"action": "type", "text": "!"}]);
    c.call("batch", json!({"steps": steps})).await;
    let has = c.a.js("document.getElementById('c').dataset.all").await;
    assert!(has.contains("Dear Ines!") && has.contains("the lift is mended.") && has.contains("true"), "{has}");
    println!("an editor on a canvas: {} calls", c.calls());
    c.a.stop().await;
}

// Cards moved by the mouse and cards moved by the browser's own dragging:
// which of the two a page has, nobody can see.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dragging_of_either_kind() {
    let own = "<div id=c draggable=true ondragstart=\"event.dataTransfer.setData('text/plain','card-7')\" style='width:90px;height:40px'>Card</div>\
               <div aria-label=Done ondragover='event.preventDefault()' ondrop=\"event.preventDefault();o.textContent='got '+event.dataTransfer.getData('text/plain')\" style='margin-top:80px;width:200px;height:120px'>Done</div><p id=o></p>";
    let mouse = "<div id=c style='position:absolute;left:20px;top:20px;width:90px;height:40px;background:#cde'>Card</div><div id=d aria-label=Done style='position:absolute;left:20px;top:200px;width:200px;height:120px;background:#eee'>Done</div><p id=o style='margin-top:350px'></p>\
<script>let from=null;c.onmousedown=e=>{from=[e.clientX,e.clientY];e.preventDefault()};onmousemove=e=>{if(!from)return;const dx=e.clientX-from[0],dy=e.clientY-from[1];if(Math.hypot(dx,dy)>5)c.style.transform=`translate(${dx}px,${dy}px)`};\
onmouseup=e=>{if(!from)return;from=null;c.hidden=true;const over=document.elementFromPoint(e.clientX,e.clientY);c.hidden=false;o.textContent=over===d?'moved':'missed'}</script>";
    let Some(c) = Counted::on(&[("/own", own), ("/mouse", mouse)]).await else { return };
    for (path, want) in [("/own", "got card-7"), ("/mouse", "moved")] {
        for way in ["mouse_drag", "drag_native"] {
            c.go(path).await;
            let out = c.call(way, json!({"target": "Card", "to": "Done"})).await;
            assert!(out.contains(want), "{path} {way}: {out}");
        }
    }
    c.a.stop().await;
}

// A file of the page's own making and one of the server's: where they are is
// in the answer to the click.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_and_the_same_file_uploaded() {
    let page = "<a href=/file>Export</a> <button onclick=\"const a=document.createElement('a');a.href=window.URL.createObjectURL(new Blob(['x,y\\n1,2\\n']));a.download='made.csv';a.click()\">Make</button>\
                <label>Import <input type=file onchange=\"this.files[0].text().then(t=>o.textContent=this.files[0].name+': '+t)\"></label><p id=o></p>";
    let Some(c) = Counted::on(&[("/", page)]).await else { return };
    c.go("/").await;
    for (button, name, holds) in [("Export", "report", "a,b"), ("Make", "made", "x,y")] {
        let out = c.call("click", json!({"target": button})).await;
        let path = out.lines().find_map(|l| l.strip_prefix("downloaded ")).filter(|p| p.contains(name) && std::path::Path::new(p).is_file()).unwrap_or_else(|| panic!("where the file is, is not told: {out}"));
        let out = c.call("upload_file", json!({"target": "Import", "path": path})).await;
        assert!(out.contains(holds), "{out}");
    }
    println!("two downloads and uploads: {} calls", c.calls());
    c.a.stop().await;
}

// Controls in a shadow root in a frame of another site.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shadow_root_in_a_frame_of_another_site() {
    let inner = "<div id=h></div><script>const s=h.attachShadow({mode:'open'});s.innerHTML='<label>Card holder <input></label><label>Plan <select><option>Solo<option>Team</select></label><label><input type=checkbox> Keep</label><div style=height:900px></div><button>Confirm</button><p></p>';\
s.querySelector('button').onclick=()=>{s.querySelector('p').textContent='Confirmed '+[s.querySelector('input').value,s.querySelector('select').value,s.querySelector('[type=checkbox]').checked].join('/')}</script>";
    let there = serve(&[("/inner", inner)]).await.replace("127.0.0.1", "localhost");
    let page = format!("<h1>Checkout</h1><div style='height:500px'></div><iframe src={there}/inner width=500 height=250></iframe><button>Back</button>");
    let Some(c) = Counted::on(&[("/", &page)]).await else { return };
    c.go("/").await;
    let out = c.call("find", json!({"query": "Confirm"})).await;
    assert!(out.contains("button"), "{out}");
    let out = c.call("fill", json!({"fields": {"Card holder": "Ada", "Plan": "Team", "Keep": true}, "submit": "Confirm"})).await;
    assert!(out.contains("Confirmed Ada/Team/true"), "{out}");
    println!("a shadow root in another site's frame: {} calls", c.calls());
    c.a.stop().await;
}

// Drawn anew five times a second, with rows pushed in above.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_changes_under_the_hands() {
    let page = "<h1>Queue</h1><div id=l></div><p id=o></p><script>let n=40,did=[];const draw=()=>{l.innerHTML='';for(let i=n;i>n-12;i--){const r=document.createElement('p');r.innerHTML='Request '+i+' <button>Accept</button> <input aria-label=\"Note '+i+'\">';\
const f=r.querySelector('input');f.value=(window.notes||={})[i]||'';f.oninput=()=>notes[i]=f.value;r.querySelector('button').onclick=()=>{did.push(i);o.textContent='accepted '+did.join(', ')};l.append(r)}};draw();setInterval(draw,200);setInterval(()=>{n++},700)</script>";
    let Some(c) = Counted::on(&[("/", page)]).await else { return };
    c.go("/").await;
    // Every sixth press falls into a redraw, whoever makes it: what comes of
    // it is seen, and it is made again.
    let accept = |which: &'static str, want: &'static str| {
        let c = &c;
        async move {
            for _ in 0..4 {
                let out = c.call("click", json!({"target": which})).await;
                if out.contains(want) {
                    return;
                }
                assert!(!out.contains("accepted 4"), "another row was pressed: {out}");
                assert!(!out.contains("Clicked"), "called done, and the page did not take it: {out}");
            }
            panic!("{which} was never accepted");
        }
    };
    accept("Accept Request 38", "accepted 38").await;
    c.call("input", json!({"target": "Note 39", "text": "call back"})).await;
    accept("Accept Request 39", "accepted 38, 39").await;
    let has = c.a.js("JSON.stringify([did, notes])").await;
    println!("a page that changes: {} calls; {has}", c.calls());
    c.a.stop().await;
}

/// "Clicked" is said of a click the page took, however the page behaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_click_the_page_did_not_take_is_not_called_done() {
    let count = "<p id=o>none</p><script>let n=0;const did=()=>{o.textContent='taken '+(++n)};";
    // Drawn anew so often that no press and its release meet the same button.
    let restless = format!("<div id=l></div>{count}const draw=()=>{{l.innerHTML='<button>Save</button>';l.firstChild.onclick=did}};draw();setInterval(draw,6)</script>");
    // Chosen with the press itself, and gone before the release.
    let eager = format!("<div role=option id=a tabindex=0 style='width:100px;cursor:pointer'>Paris</div>{count}a.addEventListener('mousedown',()=>{{a.remove();did()}})</script>");
    // Busy most of the time.
    let busy = format!("<button onclick=did()>Save</button>{count}setInterval(()=>{{const t=Date.now();while(Date.now()-t<600);}},700)</script>");
    let Some(c) = Counted::on(&[("/restless", &restless), ("/eager", &eager), ("/busy", &busy)]).await else { return };
    c.go("/restless").await;
    let at = c.a.js("const r = document.querySelector('button').getBoundingClientRect(); return JSON.stringify([Math.round(r.x + r.width / 2), Math.round(r.y + r.height / 2)])").await;
    let at: Vec<i64> = regex::Regex::new(r"\[(\d+),(\d+)\]").unwrap().captures(&at).map(|m| vec![m[1].parse().unwrap(), m[2].parse().unwrap()]).unwrap_or_else(|| panic!("{at}"));
    let mut took = 0;
    for (action, params) in [("click", json!({"target": "Save"})), ("mouse_click", json!({"x": at[0], "y": at[1]}))] {
        for _ in 0..3 {
            let r = c.a.call(action, params.clone()).await;
            let (said, out) = (!r.is_error, r.output);
            let now = c.a.js("return 'n=' + document.querySelector('#o').textContent").await;
            let n: usize = regex::Regex::new(r"n=taken (\d+)").unwrap().captures(&now).map_or(0, |m| m[1].parse().unwrap());
            assert_eq!(said, n > took, "{action} says {out}, the page says {now}");
            assert!(said || action == "click" || out.contains("did not take it"), "{out}");
            took = n;
        }
    }
    c.go("/eager").await;
    let out = c.call("click", json!({"target": "Paris"})).await;
    assert!(out.contains("Clicked") && out.contains("taken 1"), "{out}");
    c.go("/busy").await;
    let out = c.call("click", json!({"target": "Save"})).await;
    assert!(out.contains("Clicked"), "{out}");
    assert!(c.a.js("return document.querySelector('#o').textContent").await.contains("taken 1"));
    c.a.stop().await;
}
