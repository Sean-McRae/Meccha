//! D-Bus as far as the controls of Linux programs need it: sign in, call,
//! take the answer. Many questions go out at once and their answers are
//! gathered afterwards, which is what makes a whole window readable in one go.

use crate::Result;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum V {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Path(String),
    Sig(String),
    /// Of arrays, structs and pairs alike.
    List(Vec<V>),
    /// A value and what it is.
    Any(String, Box<V>),
}

impl V {
    pub fn text(&self) -> &str {
        match self {
            V::Str(s) | V::Path(s) | V::Sig(s) => s,
            V::Any(_, v) => v.text(),
            _ => "",
        }
    }

    pub fn list(&self) -> &[V] {
        match self {
            V::List(l) => l,
            V::Any(_, v) => v.list(),
            _ => &[],
        }
    }

    pub fn number(&self) -> Option<f64> {
        Some(match self {
            V::Byte(n) => *n as f64,
            V::I16(n) => *n as f64,
            V::U16(n) => *n as f64,
            V::I32(n) => *n as f64,
            V::U32(n) => *n as f64,
            V::I64(n) => *n as f64,
            V::U64(n) => *n as f64,
            V::F64(n) => *n,
            V::Any(_, v) => return v.number(),
            _ => return None,
        })
    }

    pub fn yes(&self) -> bool {
        match self {
            V::Bool(b) => *b,
            V::Any(_, v) => v.yes(),
            _ => false,
        }
    }
}

fn align(out: &mut Vec<u8>, n: usize) {
    while out.len() % n != 0 {
        out.push(0);
    }
}

fn put(out: &mut Vec<u8>, v: &V) {
    match v {
        V::Byte(b) => out.push(*b),
        V::Bool(b) => put(out, &V::U32(*b as u32)),
        V::I16(n) => {
            align(out, 2);
            out.extend(n.to_le_bytes());
        }
        V::U16(n) => {
            align(out, 2);
            out.extend(n.to_le_bytes());
        }
        V::I32(n) => {
            align(out, 4);
            out.extend(n.to_le_bytes());
        }
        V::U32(n) => {
            align(out, 4);
            out.extend(n.to_le_bytes());
        }
        V::I64(n) => {
            align(out, 8);
            out.extend(n.to_le_bytes());
        }
        V::U64(n) => {
            align(out, 8);
            out.extend(n.to_le_bytes());
        }
        V::F64(n) => {
            align(out, 8);
            out.extend(n.to_le_bytes());
        }
        V::Str(s) | V::Path(s) => {
            put(out, &V::U32(s.len() as u32));
            out.extend(s.as_bytes());
            out.push(0);
        }
        V::Sig(s) => {
            out.push(s.len() as u8);
            out.extend(s.as_bytes());
            out.push(0);
        }
        V::Any(sig, v) => {
            put(out, &V::Sig(sig.clone()));
            put(out, v);
        }
        V::List(l) => l.iter().for_each(|v| put(out, v)),
    }
}

/// Read values by their signature.
struct Take<'a> {
    data: &'a [u8],
    at: usize,
}

impl Take<'_> {
    fn bytes(&mut self, n: usize, to: usize) -> Option<&[u8]> {
        self.at = self.at.div_ceil(to) * to;
        let b = self.data.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(b)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4, 4)?.try_into().ok()?))
    }

    fn string(&mut self, n: usize) -> Option<String> {
        let s = String::from_utf8_lossy(self.bytes(n, 1)?).into_owned();
        self.at += 1;
        Some(s)
    }

    /// One value; `sig` moves past what it is.
    fn one(&mut self, sig: &mut &[u8]) -> Option<V> {
        let (kind, rest) = sig.split_first()?;
        *sig = rest;
        Some(match kind {
            b'y' => V::Byte(self.bytes(1, 1)?[0]),
            b'b' => V::Bool(self.u32()? != 0),
            b'n' => V::I16(i16::from_le_bytes(self.bytes(2, 2)?.try_into().ok()?)),
            b'q' => V::U16(u16::from_le_bytes(self.bytes(2, 2)?.try_into().ok()?)),
            b'i' => V::I32(self.u32()? as i32),
            b'u' | b'h' => V::U32(self.u32()?),
            b'x' => V::I64(i64::from_le_bytes(self.bytes(8, 8)?.try_into().ok()?)),
            b't' => V::U64(u64::from_le_bytes(self.bytes(8, 8)?.try_into().ok()?)),
            b'd' => V::F64(f64::from_le_bytes(self.bytes(8, 8)?.try_into().ok()?)),
            b's' => {
                let n = self.u32()? as usize;
                V::Str(self.string(n)?)
            }
            b'o' => {
                let n = self.u32()? as usize;
                V::Path(self.string(n)?)
            }
            b'g' => {
                let n = self.bytes(1, 1)?[0] as usize;
                V::Sig(self.string(n)?)
            }
            b'v' => {
                let n = self.bytes(1, 1)?[0] as usize;
                let inner = self.string(n)?;
                let v = self.one(&mut inner.as_bytes())?;
                V::Any(inner, Box::new(v))
            }
            b'(' | b'{' => {
                self.at = self.at.div_ceil(8) * 8;
                let mut out = Vec::new();
                while !matches!(sig.first()?, b')' | b'}') {
                    out.push(self.one(sig)?);
                }
                *sig = &sig[1..];
                V::List(out)
            }
            b'a' => {
                let n = self.u32()? as usize;
                let of = *sig;
                let to = match of.first()? {
                    b'(' | b'{' | b'x' | b't' | b'd' => 8,
                    b'n' | b'q' => 2,
                    b'y' | b'g' | b'v' => 1,
                    _ => 4,
                };
                self.at = self.at.div_ceil(to) * to;
                let end = self.at.checked_add(n)?;
                if end > self.data.len() {
                    return None;
                }
                let mut out = Vec::new();
                while self.at < end {
                    let mut s = of;
                    out.push(self.one(&mut s)?);
                }
                *sig = &sig[whole(of)?..];
                V::List(out)
            }
            _ => return None,
        })
    }
}

/// The length of the first complete type in a signature.
fn whole(sig: &[u8]) -> Option<usize> {
    match sig.first()? {
        b'a' => Some(1 + whole(&sig[1..])?),
        b'(' | b'{' => {
            let mut depth = 0;
            for (i, c) in sig.iter().enumerate() {
                match c {
                    b'(' | b'{' => depth += 1,
                    b')' | b'}' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            None
        }
        _ => Some(1),
    }
}

/// A question: to whom, about which object, what, with what.
#[derive(Clone, Debug)]
pub struct Call {
    pub to: String,
    pub path: String,
    pub on: &'static str,
    pub what: &'static str,
    pub sig: &'static str,
    pub args: Vec<V>,
}

impl Call {
    pub fn new(to: &str, path: &str, on: &'static str, what: &'static str) -> Call {
        Call { to: to.into(), path: path.into(), on, what, sig: "", args: Vec::new() }
    }

    pub fn with(self, sig: &'static str, args: Vec<V>) -> Call {
        Call { sig, args, ..self }
    }

    /// A property of the object.
    pub fn property(to: &str, path: &str, on: &str, name: &str) -> Call {
        Call::new(to, path, "org.freedesktop.DBus.Properties", "Get").with("ss", vec![V::Str(on.into()), V::Str(name.into())])
    }

    fn bytes(&self, serial: u32) -> Vec<u8> {
        let mut body = Vec::new();
        self.args.iter().for_each(|a| put(&mut body, a));
        // No service is started just to be asked.
        let mut out = vec![b'l', 1, 2, 1];
        put(&mut out, &V::U32(body.len() as u32));
        put(&mut out, &V::U32(serial));
        let mut fields = vec![(1u8, "o", V::Path(self.path.clone())), (2, "s", V::Str(self.on.into())), (3, "s", V::Str(self.what.into()))];
        if !self.to.is_empty() {
            fields.push((6, "s", V::Str(self.to.clone())));
        }
        if !self.sig.is_empty() {
            fields.push((8, "g", V::Sig(self.sig.into())));
        }
        let at = out.len();
        put(&mut out, &V::U32(0));
        for (code, sig, v) in fields {
            align(&mut out, 8);
            out.push(code);
            put(&mut out, &V::Any(sig.into(), Box::new(v)));
        }
        let n = (out.len() - at - 4) as u32;
        out[at..at + 4].copy_from_slice(&n.to_le_bytes());
        align(&mut out, 8);
        out.extend(body);
        out
    }
}

pub struct Bus {
    stream: UnixStream,
    serial: u32,
    /// Asked, and not answered in time: to whom, by number.
    owed: HashMap<u32, String>,
}

impl Bus {
    /// An address as D-Bus writes it: `unix:path=/run/…;unix:abstract=…`.
    pub fn open(address: &str) -> Result<Bus> {
        let mut why = "no address".to_string();
        for one in address.split(';') {
            let Some(rest) = one.strip_prefix("unix:") else { continue };
            for (k, v) in rest.split(',').filter_map(|p| p.split_once('=')) {
                let stream = match k {
                    "path" => UnixStream::connect(plain(v)),
                    #[cfg(target_os = "linux")]
                    "abstract" => {
                        use std::os::linux::net::SocketAddrExt;
                        std::os::unix::net::SocketAddr::from_abstract_name(plain(v)).and_then(|a| UnixStream::connect_addr(&a))
                    }
                    _ => continue,
                };
                match stream.map_err(|e| e.to_string()).and_then(Bus::greet) {
                    Ok(b) => return Ok(b),
                    Err(e) => why = e,
                }
            }
        }
        Err(format!("the bus of this session cannot be reached: {why}"))
    }

    pub fn session() -> Result<Bus> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| format!("unix:path=/run/user/{}/bus", unsafe { libc::getuid() }));
        Bus::open(&address)
    }

    fn greet(mut stream: UnixStream) -> Result<Bus> {
        let bad = |e: std::io::Error| e.to_string();
        stream.set_read_timeout(Some(Duration::from_millis(1_500))).map_err(bad)?;
        stream.set_write_timeout(Some(Duration::from_millis(1_500))).map_err(bad)?;
        let uid: String = unsafe { libc::getuid() }.to_string().bytes().map(|b| format!("{b:02x}")).collect();
        stream.write_all(format!("\0AUTH EXTERNAL {uid}\r\n").as_bytes()).map_err(bad)?;
        let mut line = Vec::new();
        let mut b = [0u8];
        while !line.ends_with(b"\r\n") {
            stream.read_exact(&mut b).map_err(bad)?;
            line.push(b[0]);
        }
        if !line.starts_with(b"OK") {
            return Err("it does not let us in".into());
        }
        stream.write_all(b"BEGIN\r\n").map_err(bad)?;
        let mut bus = Bus { stream, serial: 0, owed: HashMap::new() };
        bus.ask(Call::new("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello"))?;
        Ok(bus)
    }

    /// One question.
    pub fn ask(&mut self, call: Call) -> Result<V> {
        self.all(&[call], Duration::from_millis(1_500)).pop().unwrap_or_else(|| Err("no answer".into()))
    }

    /// Many questions at once; the answers in their order. What takes longer
    /// than `within` counts as not answered.
    pub fn all(&mut self, calls: &[Call], within: Duration) -> Vec<Result<V>> {
        let end = Instant::now() + within;
        let mut out: Vec<Result<V>> = Vec::with_capacity(calls.len());
        // Not so many at once that both sides wait for the other to read.
        for some in calls.chunks(200) {
            let mut bytes = Vec::new();
            let mut open: HashMap<u32, usize> = HashMap::new();
            for (i, c) in some.iter().enumerate() {
                self.serial += 1;
                open.insert(self.serial, out.len() + i);
                bytes.extend(c.bytes(self.serial));
            }
            out.extend(some.iter().map(|_| Err("no answer".into())));
            if let Err(e) = self.stream.write_all(&bytes) {
                let all = out.len();
                out[all - some.len()..].iter_mut().for_each(|r| *r = Err(e.to_string()));
                continue;
            }
            while !open.is_empty() {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let _ = self.stream.set_read_timeout(Some(left));
                let Ok((to, answer)) = self.message() else { break };
                if let Some(i) = open.remove(&to) {
                    out[i] = answer;
                } else {
                    self.owed.remove(&to);
                }
            }
            let first = out.len() - some.len();
            self.owed.extend(open.into_iter().map(|(n, i)| (n, some[i - first].to.clone())));
        }
        out
    }

    /// Whether this program still has questions of ours before it, after
    /// waiting for that so long. It answers all of them in the end, also those
    /// nobody waits for any more, and each new one only after them.
    pub fn behind(&mut self, who: &str, most: Duration) -> bool {
        let end = Instant::now() + most;
        while self.owed.values().any(|to| to == who) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            let _ = self.stream.set_read_timeout(Some(left));
            match self.message() {
                Ok((to, _)) => {
                    self.owed.remove(&to);
                }
                Err(_) => return true,
            }
        }
        false
    }

    /// The next message: which question it answers, and how.
    fn message(&mut self) -> std::io::Result<(u32, Result<V>)> {
        let mut head = [0u8; 16];
        self.stream.read_exact(&mut head)?;
        let n = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]) as usize;
        let (body, fields) = (n(4), n(12));
        let mut rest = vec![0u8; fields.div_ceil(8) * 8 + body];
        // The whole of it has been sent when its head is there.
        self.stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        self.stream.read_exact(&mut rest)?;
        if head[0] != b'l' {
            // Nobody on a machine of this kind writes the other way round.
            return Ok((0, Err("unreadable".into())));
        }
        let mut whole_head = head[12..].to_vec();
        whole_head.extend(&rest[..fields]);
        let mut take = Take { data: &whole_head, at: 0 };
        let (mut to, mut sig, mut wrong) = (0, String::new(), String::new());
        if let Some(V::List(all)) = shifted(&mut take) {
            for f in &all {
                match f.list() {
                    [V::Byte(5), v] => to = v.number().unwrap_or(0.0) as u32,
                    [V::Byte(8), v] => sig = v.text().into(),
                    [V::Byte(4), v] => wrong = v.text().into(),
                    _ => {}
                }
            }
        }
        let mut take = Take { data: &rest[fields.div_ceil(8) * 8..], at: 0 };
        let mut left = sig.as_bytes();
        let mut args = Vec::new();
        while !left.is_empty() {
            match take.one(&mut left) {
                Some(v) => args.push(v),
                None => break,
            }
        }
        let answer = match head[1] {
            2 if args.len() == 1 => Ok(args.remove(0)),
            2 => Ok(V::List(args)),
            3 => Err(args.first().map(|a| a.text().to_string()).filter(|a| !a.is_empty()).unwrap_or(wrong)),
            _ => return Ok((0, Err(String::new()))),
        };
        Ok((to, answer))
    }
}

/// The fields of a head begin at its 12th byte, which is 4 past a multiple
/// of 8, as they do here.
fn shifted(take: &mut Take) -> Option<V> {
    let n = take.u32()? as usize;
    let end = 4 + n;
    let mut out = Vec::new();
    while take.at < end {
        // Aligned as in the message: 12 bytes further on.
        take.at = (take.at + 12).div_ceil(8) * 8 - 12;
        if take.at >= end {
            break;
        }
        let code = take.one(&mut b"y".as_slice())?;
        let n = take.bytes(1, 1)?[0] as usize;
        let sig = take.string(n)?;
        let v = match sig.as_str() {
            "g" => take.one(&mut b"g".as_slice())?,
            s => take.one(&mut s.as_bytes())?,
        };
        out.push(V::List(vec![code, V::Any(sig, Box::new(v))]));
    }
    Some(V::List(out))
}

/// Without the `%20` of addresses.
fn plain(s: &str) -> String {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_come_back_as_they_went() {
        let v = V::List(vec![V::Str("ab".into()), V::I32(-3), V::Bool(true)]);
        let mut out = Vec::new();
        put(&mut out, &v);
        let mut take = Take { data: &out, at: 0 };
        let mut sig: &[u8] = b"(sib)";
        assert_eq!(take.one(&mut sig), Some(v));
        assert!(sig.is_empty());
        assert_eq!(whole(b"a(so)u"), Some(5));
        assert_eq!(whole(b"a{sv}"), Some(5));
        assert_eq!(plain("/tmp/a%20b"), "/tmp/a b");
    }

    #[test]
    fn a_call_is_written_as_the_bus_reads_it() {
        let b = Call::property(":1.2", "/a", "x.y", "Name").bytes(7);
        assert_eq!(&b[..4], &[b'l', 1, 2, 1]);
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), 7);
        let fields = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
        let body = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        assert_eq!(b.len(), (16 + fields).div_ceil(8) * 8 + body);
        let head = b[12..16 + fields].to_vec();
        let all = shifted(&mut Take { data: &head, at: 0 }).unwrap();
        assert_eq!(all.list().len(), 5);
        assert_eq!(all.list()[2].list()[1].text(), "Get");
        assert_eq!(all.list()[4].list()[1].text(), "ss");
    }
}
