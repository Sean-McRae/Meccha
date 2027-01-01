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
        r.output.replace("\\\"", "\"")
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

/// The numbers a page has written into `did`.
async fn done_so_far(c: &Counted) -> Vec<u64> {
    let said = c.a.js("return 'did=' + JSON.stringify(did) + ';'").await;
    let list = said.split("did=[").nth(1).and_then(|s| s.split(']').next()).unwrap_or_else(|| panic!("{said}")).to_string();
    list.split(',').filter(|n| !n.is_empty()).map(|n| n.trim_matches(['"', '\\']).parse().unwrap()).collect()
}

/// Whose field a text went into, as the page has it.
async fn noted(c: &Counted, row: u64) -> String {
    let said = c.a.js(&format!("return 'is<' + (notes[{row}] || '') + '>; others: ' + Object.keys(notes).filter(k => k != {row} && notes[k])")).await;
    assert!(said.contains("others: ") && !said.split("others: ").nth(1).unwrap().starts_with(|c: char| c.is_ascii_digit()), "a text landed in another field: {said}");
    said.split("is<").nth(1).and_then(|s| s.split('>').next()).unwrap_or("").to_string()
}

/// One try at a press or a text: what came of it, by which way the text went,
/// and how long it took. Said in a line of its own, to be counted over many
/// rounds.
struct Try<'a> {
    c: &'a Counted,
    page: &'a str,
    what: &'a str,
    from: std::time::Instant,
}

impl<'a> Try<'a> {
    async fn new(c: &'a Counted, page: &'a str, what: &'a str) -> Try<'a> {
        c.a.js("window.ks = window.ins = 0; if (!window.counted) { window.counted = 1; addEventListener('keydown', () => window.ks++, true); addEventListener('input', () => window.ins++, true); } return 1").await;
        Try { c, page, what, from: std::time::Instant::now() }
    }

    /// `came`: whether the page has it.
    async fn told(self, took: std::time::Duration, came: bool, out: &str) {
        let done = out.contains("\"ok\":true");
        let end = if came { "arrived" } else if done { "WRONG: called done" } else { "not arrived, said so" };
        let way = match (self.what, self.c.a.js("return 'k' + (window.ks > 0) + 'i' + (window.ins > 0)").await) {
            ("press", _) => "a press",
            (_, n) if n.contains("ktrue") => "letter by letter",
            (_, n) if n.contains("itrue") => "all at once",
            _ => "not begun",
        };
        println!("tally|{}|{}|{end}|{way}|{}", self.page, self.what, took.as_millis());
    }
}

// Drawn anew five times a second, with rows pushed in above. Every press and
// every text goes where it was meant, or nowhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_changes_under_the_hands() {
    let page = "<h1>Queue</h1><div id=l></div><p id=o></p><script>let n=40,did=[];const draw=()=>{l.innerHTML='';for(let i=n;i>28;i--){const r=document.createElement('p');r.innerHTML='Request '+i+' <button>Accept</button> <input aria-label=\"Note '+i+'\">';\
const f=r.querySelector('input');f.value=(window.notes||={})[i]||'';f.oninput=()=>notes[i]=f.value;r.querySelector('button').onclick=()=>{did.push(i);o.textContent='accepted '+did.join(', ')};l.append(r)}};draw();setInterval(draw,200);setInterval(()=>{n++},700)</script>";
    let Some(c) = Counted::on(&[("/", page)]).await else { return };
    c.go("/").await;
    // Every sixth press falls into a redraw, whoever makes it: what comes of
    // it is seen, and it is made again.
    let accept = |which: u64, want: &'static [u64]| {
        let c = &c;
        async move {
            let mut said = Vec::new();
            for _ in 0..8 {
                let t = Try::new(c, "drawn anew", "press").await;
                let out = c.call("click", json!({"target": format!("Accept Request {which}")})).await;
                let (took, did) = (t.from.elapsed(), done_so_far(c).await);
                t.told(took, did == want, &out).await;
                assert!(did.iter().all(|n| want.contains(n)), "another row was pressed: {did:?} {out}");
                if did == want {
                    // Which row it was is left out where a busy page does not say
                    // so in time; another one is never named.
                    let named = out.split("Clicked button \\\"Accept\\\" (").nth(1).or(out.split("Clicked button \"Accept\" (").nth(1));
                    assert!(named.map_or(out.contains("Clicked button") || out.contains("did not take it"), |n| n.starts_with(&format!("Request {which})"))), "{out}");
                    return;
                }
                assert!(!out.contains("Clicked"), "called done, and the page did not take it: {out}");
                said.push(out.chars().take(300).collect::<String>());
            }
            panic!("{which} was never accepted: {}", said.join("\n~~ "));
        }
    };
    accept(38, &[38]).await;
    let mut said = Vec::new();
    for _ in 0..8 {
        let t = Try::new(&c, "drawn anew", "text").await;
        let out = c.call("input", json!({"target": "Note 39", "text": "call back"})).await;
        let (took, has) = (t.from.elapsed(), noted(&c, 39).await);
        t.told(took, has == "call back", &out).await;
        said.push(out.chars().take(500).collect::<String>());
        // A redraw can take the text out again, and it is said that it did.
        if out.contains("Typed") && !out.contains("the field is empty now") {
            assert_eq!(has, "call back", "{out}");
            break;
        }
    }
    assert_eq!(noted(&c, 39).await, "call back", "{}", said.join("\n~~ "));
    accept(39, &[38, 39]).await;
    let has = c.a.js("JSON.stringify([did, notes])").await;
    println!("a page that changes: {} calls; {has}", c.calls());
    c.a.stop().await;
}

/// The page moves at the worst moment, each time once: as the mouse arrives,
/// with the press itself, as the field gets the keyboard, in the middle of a
/// text. Its rows are new ones, or the old ones with other texts in them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_neighbour_gets_neither_the_press_nor_the_text() {
    let rows = |keep: bool| {
        format!(
            "<h1>Queue</h1><div id=l></div><script>let n=40,did=[],notes={{}},ps=[],moved=0;const l=document.querySelector('#l');\
const draw=()=>{{if(!{keep})l.innerHTML='';for(let k=0;k<8;k++){{let r={keep}&&ps[k];if(!r){{r=document.createElement('p');r.innerHTML='<span></span> <button>Accept</button> <input>';ps[k]=r;l.append(r);\
r.querySelector('button').onclick=()=>did.push(r.i);r.querySelector('input').oninput=e=>{{notes[r.i]=e.target.value}}}}r.i=n-k;r.querySelector('span').textContent='Request '+r.i;r.querySelector('input').value=notes[r.i]||''}}}};\
draw();const on=new URLSearchParams(location.search).get('on');const once=()=>{{if(!moved++){{n++;draw()}}}};\
if(on==='third')l.addEventListener('input',e=>{{if(e.target.value.length===3)setTimeout(once)}});\
else if(on==='between')l.addEventListener('keydown',e=>{{if(e.target.value.length===3)once()}});else if(on)l.addEventListener(on,once,true)</script>"
        )
    };
    let (new, same) = (rows(false), rows(true));
    let Some(c) = Counted::on(&[("/new", &new), ("/same", &same)]).await else { return };
    let line = |view: &str, row: u64, what: &str| -> u64 {
        let after = view.split(&format!("Request {row}\n")).nth(1).unwrap_or_else(|| panic!("{view}"));
        let line = after.lines().find(|l| l.contains(what)).unwrap();
        line.trim().trim_start_matches('[').split(']').next().unwrap().parse().unwrap()
    };
    for page in ["/new", "/same"] {
        for on in ["pointermove", "pointerdown", "mousedown"] {
            for by in ["words", "index", "place"] {
                let view = c.go(&format!("{page}?on={on}")).await;
                let case = format!("{page} {on} {by}");
                let out = match by {
                    "words" => c.call("click", json!({"target": "Accept Request 39"})).await,
                    "index" => c.call("click", json!({"index": line(&view, 39, "Accept")})).await,
                    _ => {
                        let at = c.a.js("const r = ps.find(p => p.i === 39).querySelector('button').getBoundingClientRect(); return 'x' + Math.round(r.x + r.width / 2) + 'y' + Math.round(r.y + r.height / 2) + 'z'").await;
                        let at = regex::Regex::new(r"x(\d+)y(\d+)z").unwrap().captures(&at).unwrap();
                        c.call("mouse_click", json!({"x": at[1].parse::<i64>().unwrap(), "y": at[2].parse::<i64>().unwrap()})).await
                    }
                };
                let did = done_so_far(&c).await;
                assert!(did.is_empty() || did == [39], "{case}: another row was pressed: {did:?} {out}");
                // What moved before the press is found again by what it was
                // called; a place has no name, so the agent looks.
                if on == "pointermove" && by != "place" {
                    assert!(did == [39] && out.contains("Clicked button \"Accept\" (Request 39)"), "{case}: {did:?} {out}");
                }
                if did.is_empty() {
                    assert!(out.contains("nothing was pressed") && out.contains("\"Accept\" (Request 40)") || out.contains("did not take it"), "{case}: {out}");
                }
            }
        }
        for on in ["", "focusin", "third", "between"] {
            for by in ["index", "fill"] {
                let view = c.go(&format!("{page}?on={on}")).await;
                let case = format!("{page} {on} {by}");
                let index = line(&view, 39, "textbox");
                let kind = format!("moves once: {}{}", if on.is_empty() { "never" } else { on }, if page == "/same" { ", same rows" } else { "" });
                let t = Try::new(&c, &kind, "text").await;
                let out = match by {
                    "index" => c.call("input", json!({"index": index, "text": "call back"})).await,
                    _ => c.call("fill", json!({"fields": [{"index": index, "value": "call back"}]})).await,
                };
                let (took, has) = (t.from.elapsed(), noted(&c, 39).await);
                t.told(took, has == "call back", &out).await;
                assert_eq!(has, "call back", "{case}: {out}");
            }
        }
    }
    c.a.stop().await;
}

/// What is far below the view is in no list of the agent's, and drawn anew
/// before anything can be done with it: it is known by what it was when it
/// was found.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_below_the_view_is_followed_too() {
    let page = "<h1>Queue</h1><div id=l></div><script>let did=[];const notes={},l=document.querySelector('#l');const draw=()=>{l.innerHTML='';for(let i=70;i>28;i--){const r=document.createElement('p');\
r.innerHTML='Request '+i+' <button>Accept</button> <input aria-label=\"Note '+i+'\">';const f=r.querySelector('input');f.value=notes[i]||'';f.oninput=()=>notes[i]=f.value;r.querySelector('button').onclick=()=>did.push(i);l.append(r)}};draw();setInterval(draw,60)</script>";
    let Some(c) = Counted::on(&[("/", page)]).await else { return };
    c.go("/").await;
    let mut said = Vec::new();
    for _ in 0..4 {
        let t = Try::new(&c, "below the view", "text").await;
        let out = c.call("input", json!({"target": "Note 31", "text": "call back"})).await;
        let (took, has) = (t.from.elapsed(), noted(&c, 31).await);
        t.told(took, has == "call back", &out).await;
        said.push(out);
        if has == "call back" {
            break;
        }
    }
    assert_eq!(noted(&c, 31).await, "call back", "{}", said.join("\n~~ "));
    assert!(said.last().unwrap().contains("Typed"), "{}", said.join("\n~~ "));
    println!("a field below the view: {} calls", c.calls());
    // A button that only its row tells from the others, out of view as well.
    c.a.js("scrollTo(0, 0); return 1").await;
    said.clear();
    for _ in 0..4 {
        let t = Try::new(&c, "below the view", "press").await;
        let out = c.call("click", json!({"target": "Accept Request 30"})).await;
        let (took, did) = (t.from.elapsed(), done_so_far(&c).await);
        t.told(took, did == [30], &out).await;
        assert!(did.is_empty() || did == [30], "another row was pressed: {did:?} {out}");
        said.push(out);
        if did == [30] {
            break;
        }
    }
    assert_eq!(done_so_far(&c).await, [30], "{}", said.join("\n~~ "));
    c.a.stop().await;
}

/// The same where every answer of the browser comes later than the next
/// drawing, as on a machine with much to do: made so on purpose, so that it
/// holds on any machine. Nothing is known any more by its node when the answer
/// is there, only by what it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_that_come_after_the_next_drawing_lose_nothing() {
    // `BUSY`: ms of each 60 the page itself takes. What it throws away is gone.
    let page = "<h1>Queue</h1><div id=l></div><script>let did=[];const notes={},l=document.querySelector('#l');const draw=()=>{l.innerHTML='';for(let i=70;i>28;i--){const r=document.createElement('p');\
r.innerHTML='Request '+i+' <button>Accept</button> <input aria-label=\"Note '+i+'\">';const f=r.querySelector('input');f.value=notes[i]||'';f.oninput=()=>notes[i]=f.value;r.querySelector('button').onclick=()=>did.push(i);l.append(r)}\
window.waste=new Array(2e5).fill(i=>i);const e=performance.now()+BUSY;while(performance.now()<e);};draw();setInterval(draw,60)</script>";
    let Some(c) = Counted::on(&[("/calm", &page.replace("BUSY", "0")), ("/busy", &page.replace("BUSY", "40"))]).await else { return };
    let late = |ms: u64| c.a.hub.state().instance().unwrap().cdp().answer_late(std::time::Duration::from_millis(ms));
    for (path, ms) in [("/calm", 150), ("/busy", 0), ("/busy", 60)] {
        c.go(path).await;
        let kind = format!("{path}, answers {ms} ms late");
        for (what, row) in [("text", 31), ("press", 30)] {
            c.a.js("scrollTo(0, 0); return 1").await;
            let t = Try::new(&c, &kind, what).await;
            late(ms);
            let from = std::time::Instant::now();
            let out = match what {
                "text" => c.call("input", json!({"target": format!("Note {row}"), "text": "call back"})).await,
                _ => c.call("click", json!({"target": format!("Accept Request {row}")})).await,
            };
            let took = from.elapsed();
            late(0);
            let did = done_so_far(&c).await;
            let came = if what == "text" { noted(&c, row).await == "call back" } else { did == [row] };
            t.told(took, came, &out).await;
            assert!(did.is_empty() || did == [30], "another row was pressed: {did:?} {out}");
            assert!(came && out.contains("\"ok\":true"), "{kind}, {what}: {out}");
        }
    }
    c.a.stop().await;
}

/// The keyboard goes on by itself from a box that is full, and to an editor
/// that a key opens; what takes it away gets nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_follows_the_keyboard_only_where_it_led() {
    let code = "<p>Code</p><div id=c></div><script>for(let i=0;i<6;i++){const e=document.createElement('input');e.maxLength=1;e.ariaLabel='Digit '+(i+1);e.oninput=()=>e.nextElementSibling&&e.nextElementSibling.focus();document.querySelector('#c').append(e)}</script>";
    let sheet = "<div id=cell role=gridcell tabindex=0 style='width:120px;height:30px;border:1px solid'>empty</div><script>cell.onkeydown=()=>{const e=document.createElement('input');e.id='ed';document.body.append(e);e.focus()}</script>";
    let thief = "<label>Search <input id=s></label><label>Remark <input id=r></label><script>r.oninput=()=>{if(r.value.length===2)s.focus()}</script>";
    let later = thief.replace("s.focus()", "setTimeout(()=>s.focus())");
    let Some(c) = Counted::on(&[("/code", code), ("/sheet", sheet), ("/thief", thief), ("/later", &later)]).await else { return };
    let values = "return 'v=' + [...document.querySelectorAll('input')].map((e) => e.value).join('|') + ';'";
    c.go("/code").await;
    c.call("input", json!({"target": "Digit 1", "text": "482913"})).await;
    let has = c.a.js(values).await;
    assert!(has.contains("v=4|8|2|9|1|3;"), "{has}");
    c.go("/sheet").await;
    let at = c.a.js("cell.focus(); return document.activeElement.id").await;
    let out = c.a.call("input", json!({"text": "total"})).await.output;
    let has = c.a.js(values).await;
    assert!(at.contains("cell") && has.contains("v=total;"), "{has} {out}");
    c.go("/thief").await;
    let out = c.a.call("input", json!({"target": "Remark", "text": "urgent", "clear": false})).await;
    let has = c.a.js(values).await;
    let said = out.output.replace('\\', "");
    assert!(out.is_error && said.contains("2 of 6 characters went into \"Remark\"") && said.contains("\"Search\" has the keyboard now"), "{said}");
    assert!(has.contains("v=|ur;"), "{has}");
    // However late it comes, what is said to be written there is, and nothing
    // stands in the other.
    c.go("/later").await;
    let out = c.a.call("input", json!({"target": "Remark", "text": "urgent", "clear": false})).await;
    let has = c.a.js(values).await;
    let part = (0..=6).find(|n| has.contains(&format!("v=|{};", &"urgent"[..*n]))).unwrap_or_else(|| panic!("{has}"));
    assert!(if out.is_error { out.output.contains(&format!("{part} of 6 characters")) } else { part == 6 }, "{has} {}", out.output);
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
    for (action, params) in [("click", json!({"target": "Save"})), ("mouse_click", json!({"x": at[0], "y": at[1]})), ("batch", json!({"steps": [{"action": "mouse_down", "x": at[0], "y": at[1]}, {"action": "mouse_up", "x": at[0], "y": at[1]}]}))] {
        for _ in 0..3 {
            let r = c.a.call(action, params.clone()).await;
            // A batch goes on after a step that failed and says so there.
            let (said, out) = (!r.is_error && !r.output.contains("did not take it"), r.output);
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
