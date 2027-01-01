//! What a call goes to: the systems a command, a fetch or a browser step
//! names as where it connects, told from addresses that are only data (a
//! payload, a line of a report).

use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aim {
    pub host: String,
    /// `None` when the call leaves it open.
    pub port: Option<u16>,
    /// It only reads what is there: no data added, nothing tried.
    pub plain: bool,
    /// A command, held by the fence where there is one.
    pub fenced: bool,
    /// Written in a program: where it goes, or only something it sends.
    pub code: bool,
}

impl Aim {
    pub fn shown(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        self.port.map_or(host.clone(), |p| format!("{host}:{p}"))
    }
}

/// Programs that get things from the web by name.
const GETS: &[&str] = &["git", "gh", "pip", "pip3", "pipx", "uv", "npm", "npx", "pnpm", "yarn", "cargo", "rustup", "go", "gem", "apt", "apt-get", "brew", "docker", "podman", "snap"];
/// Programs that fetch an address they are given.
const FETCHES: &[&str] = &["curl", "wget", "http", "https", "xh", "aria2c"];
/// Programs whose words are text, not places.
const TEXT: &[&str] = &[
    "echo", "printf", "cat", "grep", "egrep", "rg", "sed", "awk", "tee", "test", "[", "[[", "ls", "cd", "mkdir", "rm", "cp", "mv", "export", "sleep", "head", "tail", "wc", "jq", "sort", "uniq", "cut", "tr", "diff",
    "getent", "dig", "nslookup", "host", "ping", "base64", "for", "case", "read", "local", "declare", "return", "true", "false", "kill", "ps", "ss", "touch", "chmod", "find", "xargs",
];
/// Programs whose bare words are places.
const PLACES: &[&str] = &["nc", "ncat", "netcat", "socat", "telnet", "ssh", "ftp", "nmap", "masscan", "naabu", "rustscan", "nikto", "hydra", "whatweb", "wafw00f", "sslscan", "testssl", "testssl.sh", "enum4linux", "smbclient", "crackmapexec", "netexec"];
const CODE: &[&str] = &["python", "python3", "node", "deno", "bun", "ruby", "perl", "php", "pwsh", "powershell"];
/// Before the program itself.
const BEFORE: &[&str] = &["sudo", "env", "time", "nohup", "exec", "do", "then", "else", "if", "elif", "while", "until", "!", "{", "command", "stdbuf", "nice", "proxychains", "proxychains4"];

pub fn of(tool: &str, input: &Value) -> Vec<Aim> {
    if let Some((alias, aliased)) = crate::tools::registry::permission_alias(tool, input) {
        return of(&alias, &aliased);
    }
    if tool == "Bash" {
        return shell(input["command"].as_str().unwrap_or(""));
    }
    if !matches!(tool, "WebFetch" | "Browser") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for sink in crate::security::egress::sinks(tool, input, &|_| true) {
        if let Some(aim) = sink.url.as_deref().and_then(|u| address(u, false)) {
            push(&mut out, aim);
        }
    }
    out
}

/// The sites into whose pages a browser step types, as
/// [`crate::tools::browser::placed`] names them.
pub fn typed(placed: &Value) -> Vec<Aim> {
    use crate::security::egress::{sinks, SinkKind};
    if !sinks("Browser", placed, &|_| true).iter().any(|sink| sink.kind == SinkKind::Type) {
        return Vec::new();
    }
    let aim = |site: &String| {
        // A site is named with its port only where that is not the usual one.
        let target = super::Target::read(site).filter(|_| !site.contains("://"))?;
        let port = target.port.or_else(|| super::loopback(&target.host).then_some(80));
        Some(Aim { host: target.host, port, plain: false, fenced: false, code: false })
    };
    crate::tools::browser::sites(placed).iter().filter_map(aim).collect()
}

/// Whether a call could try something: whatever is not plainly reading a
/// page on the web or working on this machine alone. A program may connect
/// without its command saying so.
pub fn may_try(tool: &str, input: &Value) -> bool {
    if let Some((alias, aliased)) = crate::tools::registry::permission_alias(tool, input) {
        return may_try(&alias, &aliased);
    }
    let near = |a: &Aim| super::loopback(&a.host) || a.host.parse::<std::net::IpAddr>().is_ok_and(|ip| crate::security::egress::private_kind(ip).is_some());
    let runs = |command: &str| !crate::shell::is_read_only(command) && !stays_here(command);
    of(tool, input).iter().any(|a| !a.plain || near(a)) || (tool == "Bash" && runs(input["command"].as_str().unwrap_or("")))
}

/// Programs that make, move and drop files or print a text, and never connect
/// to anything.
const STAYS: &[&str] = &["mkdir", "rmdir", "mv", "cp", "rm", "touch", "cat", "echo", "printf", "true"];

/// Whether all of a command only makes, moves or drops files in its folder, or
/// writes a text into one, as the file tools do. A strict list: nothing that
/// is put in from elsewhere (`$x`, `$(…)`), no pipe, no other program, and no
/// place outside, which could be on another machine. Its other rules and
/// questions stay as they are.
fn stays_here(command: &str) -> bool {
    use crate::shell::Part;
    let Some(parts) = crate::shell::parse(command) else { return false };
    let known = |words: &[Vec<Part>]| words.iter().flatten().all(|p| matches!(p, Part::Bare(_) | Part::Quoted(_)));
    let here = |path: &str| {
        !path.is_empty() && !path.starts_with('/') && !path.contains(['\\', '~', ':', '{', '$', '`', '(']) && !path.split('/').any(|step| step == "..")
    };
    let one = |part: &crate::shell::Segment| {
        let Some((program, args)) = part.words.split_first() else { return false };
        let texts = matches!(program.as_str(), "echo" | "printf");
        let fits = |arg: &String| if arg.starts_with('-') { texts || !arg.contains(['/', '\\', '~', ':', '=']) } else { texts || here(arg) };
        let lands = |(op, target): &(String, String)| {
            let plain = op.trim_start_matches(|c: char| c.is_ascii_digit());
            match plain {
                ">" | ">>" | ">|" | "&>" | "&>>" => target == "/dev/null" || here(target),
                ">&" => target.chars().all(|c| c.is_ascii_digit()),
                // A text that stands in the command itself.
                "<<" | "<<-" => true,
                _ => false,
            }
        };
        STAYS.contains(&program.as_str())
            && matches!(part.op.as_str(), "" | "&&" | "||" | ";" | "\n")
            && part.assignments.is_empty()
            && part.read.scope.is_empty()
            && known(&part.read.words)
            && known(&part.read.targets)
            && args.iter().all(fits)
            && part.redirects.iter().all(lands)
    };
    !parts.is_empty() && parts.iter().all(one)
}

fn push(out: &mut Vec<Aim>, aim: Aim) {
    match out.iter_mut().find(|a| a.host == aim.host && a.port == aim.port) {
        Some(known) => known.plain &= aim.plain,
        None => out.push(aim),
    }
}

/// An address with nothing in it but where a page is.
fn only_a_page(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r).split_once('/').map_or("", |(_, r)| r).to_ascii_lowercase();
    !rest.contains(['\'', '"', '<', '>', '{', '}', '`', '$', '|', ';', '\\', ' ', '*']) && !["../", "%27", "%22", "%3c", "%3e", "%2e%2e", "%7b", "%24", "%60", "%3b", "%00", "%0a", "%0d"].iter().any(|bad| rest.contains(bad))
}

/// `scheme://…`, an IP or this machine by name; with `bare`, any name with
/// a dot in it.
fn address(word: &str, bare: bool) -> Option<Aim> {
    let word = word.trim_matches(['"', '\'', '(', ')', ',', ';']);
    let with_scheme = word.contains("://");
    let authority = word.split_once("://").map_or(word, |(_, r)| r).split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    // A port that is only known when it runs (`127.0.0.1:$p`).
    let open = authority.contains('$');
    let known = authority.split('$').next()?.trim_end_matches(':');
    if known.is_empty() || (open && !authority.contains(":$")) {
        return None;
    }
    let scheme = if with_scheme { word.split_once("://")?.0.to_ascii_lowercase() } else { "http".into() };
    if !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) || scheme == "file" {
        return None;
    }
    let target = super::Target::read(&format!("http://{known}"))?;
    let literal = target.host.parse::<std::net::IpAddr>().is_ok();
    // `5` and `1.2` parse as addresses and mostly are none.
    let dotted = known.matches('.').count() == 3 || known.starts_with('[');
    if !with_scheme && !(literal && dotted) && target.host != "localhost" && !bare {
        return None;
    }
    let written = known.rsplit_once(':').and_then(|(_, p)| p.trim_end_matches(']').parse::<u16>().ok()).filter(|_| !known.ends_with(']'));
    let usual = match scheme.as_str() {
        "https" | "wss" => Some(443),
        "http" | "ws" if with_scheme => Some(80),
        "ftp" => Some(21),
        "ssh" => Some(22),
        _ => None,
    };
    Some(Aim { host: target.host, port: if open { None } else { written.or(usual) }, plain: with_scheme && !open && only_a_page(word), fenced: false, code: false })
}

/// Values the command gives its own variables, a loop's all together.
fn variables(command: &str) -> BTreeMap<String, Vec<String>> {
    static SET: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static LOOP: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let set = SET.get_or_init(|| regex::Regex::new(r#"(?:^|[\s;&(])([A-Za-z_]\w*)=["']?([^\s"';&|$`()]+)"#).expect("a valid pattern"));
    let each = LOOP.get_or_init(|| regex::Regex::new(r"\bfor\s+([A-Za-z_]\w*)\s+in\s+([^;\n$`()]+)[;\n]").expect("a valid pattern"));
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in set.captures_iter(command) {
        out.entry(c[1].to_string()).or_default().push(c[2].to_string());
    }
    for c in each.captures_iter(command) {
        out.entry(c[1].to_string()).or_default().extend(c[2].split_whitespace().map(|v| v.trim_matches(['"', '\'']).to_string()));
    }
    out
}

/// `word` with every value its variables take, up to a hundred.
fn filled(word: &str, vars: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut all = vec![word.to_string()];
    for (name, values) in vars.iter().rev() {
        for pattern in [format!("${{{name}}}"), format!("${name}")] {
            all = all
                .into_iter()
                .flat_map(|w| {
                    let whole = w.match_indices(&pattern).any(|(at, _)| pattern.ends_with('}') || !w[at + pattern.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
                    if whole { values.iter().map(|v| w.replace(&pattern, v)).collect::<Vec<_>>() } else { vec![w] }
                })
                .take(100)
                .collect();
        }
    }
    all
}

pub fn shell(command: &str) -> Vec<Aim> {
    let mut out: Vec<Aim> = Vec::new();
    let vars = variables(command);
    let mut texts = vec![command.to_string()];
    texts.extend(crate::shell::inner_commands(command).into_iter().map(|i| i.text));
    let mut coded = false;
    for text in &texts {
        for segment in crate::shell::parse(text).unwrap_or_default() {
            let mut words = segment.words.iter().map(String::as_str).peekable();
            while words.peek().is_some_and(|w| BEFORE.contains(w) || w.starts_with('-') || crate::shell::is_assignment(w)) {
                words.next();
            }
            let Some(mut program) = words.next() else { continue };
            if program == "timeout" {
                program = words.by_ref().find(|w| !w.starts_with('-') && !w.starts_with(|c: char| c.is_ascii_digit())).unwrap_or("");
            }
            let program = program.rsplit('/').next().unwrap_or("");
            let rest: Vec<&str> = words.collect();
            if TEXT.contains(&program) || GETS.contains(&program) || program.is_empty() {
                continue;
            }
            if CODE.contains(&program) {
                coded = true;
                continue;
            }
            let found = if FETCHES.contains(&program) { fetched(&rest, &vars) } else { given(&rest, &vars, PLACES.contains(&program)) };
            found.into_iter().for_each(|a| push(&mut out, a));
        }
    }
    // In code a place and a payload look alike; the gate tells them apart by
    // whether the code names its target too.
    if coded {
        for aim in written(command) {
            if !out.iter().any(|o| o.host == aim.host && o.port == aim.port) {
                out.push(aim);
            }
        }
    }
    if !out.is_empty() && super::fence::holds(command) {
        out.iter_mut().for_each(|aim| aim.fenced = true);
    }
    out
}

/// The files with the programs that `command` runs: where nothing watches
/// them, they are read before they start.
pub fn scripts(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut texts = vec![command.to_string()];
    texts.extend(crate::shell::inner_commands(command).into_iter().map(|i| i.text));
    for text in &texts {
        for segment in crate::shell::parse(text).unwrap_or_default() {
            let mut words = segment.words.iter().map(String::as_str).skip_while(|w| BEFORE.contains(w) || w.starts_with('-') || crate::shell::is_assignment(w));
            let Some(program) = words.next() else { continue };
            let name = program.rsplit('/').next().unwrap_or("");
            if CODE.contains(&name) || matches!(name, "bash" | "sh" | "zsh" | "dash" | "source" | "." | "timeout") {
                out.extend(words.filter(|w| !w.starts_with('-')).map(str::to_string));
            } else if program.contains('/') {
                out.push(program.to_string());
            }
        }
    }
    out
}

/// The places written in a program, in an address or as `"host", port`.
pub fn written(code: &str) -> Vec<Aim> {
    static PAIR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pair = PAIR.get_or_init(|| regex::Regex::new(r#"["'](localhost|\d{1,3}(?:\.\d{1,3}){3})["'](?:\s*,\s*(\d{1,5})\b)?"#).expect("a valid pattern"));
    let mut out = Vec::new();
    let pairs = pair.captures_iter(code).map(|c| c.get(2).map_or(c[1].to_string(), |p| format!("{}:{}", &c[1], p.as_str())));
    for place in crate::security::egress::urls_in(code).into_iter().chain(pairs) {
        if let Some(aim) = address(&place, false) {
            push(&mut out, Aim { code: true, ..aim });
        }
    }
    out
}

/// Where curl, wget and the like go.
fn fetched(words: &[&str], vars: &BTreeMap<String, Vec<String>>) -> Vec<Aim> {
    let mut out = Vec::new();
    let mut adds = false;
    let mut words = words.iter().copied();
    while let Some(word) = words.next() {
        if let Some(long) = word.strip_prefix("--") {
            let (name, value) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v.to_string())));
            adds |= crate::security::egress::sends_body(word) || matches!(name, "cookie" | "user" | "header" | "method");
            let takes = matches!(
                name,
                "data" | "data-raw" | "data-binary" | "data-urlencode" | "data-ascii" | "form" | "form-string" | "json" | "header" | "user-agent" | "referer" | "cookie" | "cookie-jar" | "output" | "write-out" | "user" | "max-time" | "connect-timeout" | "retry" | "retry-delay" | "request" | "upload-file"
                    | "cacert" | "cert" | "key" | "resolve" | "connect-to" | "proxy" | "url" | "max-redirs" | "post-data" | "post-file" | "output-document" | "timeout" | "tries" | "method" | "body-data" | "range" | "interface" | "ciphers" | "output-dir" | "directory-prefix"
            );
            let value = value.or_else(|| takes.then(|| words.next().map(str::to_string)).flatten()).unwrap_or_default();
            match name {
                "request" | "method" => adds |= !matches!(value.to_ascii_uppercase().as_str(), "GET" | "HEAD"),
                "url" | "proxy" => filled(&value, vars).iter().filter_map(|w| address(w, true)).for_each(|a| push(&mut out, a)),
                // `name:port:address`: another machine under this name.
                "resolve" | "connect-to" => {
                    for v in filled(&value, vars) {
                        let mut parts = v.splitn(3, ':').skip(1);
                        let (port, ip) = (parts.next().and_then(|p| p.parse().ok()), parts.next().unwrap_or("").to_string());
                        if let Some(aim) = address(&ip, true) {
                            push(&mut out, Aim { port: aim.port.or(port), plain: false, ..aim });
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if let Some(cluster) = word.strip_prefix('-').filter(|c| !c.is_empty()) {
            adds |= crate::security::egress::sends_body(word) || cluster.contains(['b', 'u']) && !cluster.starts_with(['o', 'A', 'e', 'w', 'm', 'H']);
            // The letter that takes a value takes the rest, or the next word.
            if let Some(at) = cluster.find(['A', 'b', 'c', 'C', 'd', 'D', 'e', 'E', 'F', 'H', 'K', 'm', 'o', 'P', 'Q', 'r', 't', 'T', 'u', 'U', 'w', 'x', 'X', 'y', 'Y', 'z']) {
                let letter = cluster[at..].chars().next().unwrap_or(' ');
                let value = if at + 1 < cluster.len() { cluster[at + 1..].to_string() } else { words.next().unwrap_or("").to_string() };
                match letter {
                    'X' => adds |= !matches!(value.to_ascii_uppercase().as_str(), "GET" | "HEAD"),
                    'x' => filled(&value, vars).iter().filter_map(|w| address(w, true)).for_each(|a| push(&mut out, a)),
                    'H' => adds = true,
                    _ => {}
                }
            }
            continue;
        }
        filled(word, vars).iter().filter_map(|w| address(w, true)).for_each(|a| push(&mut out, a));
    }
    for aim in &mut out {
        aim.plain &= !adds;
    }
    out
}

/// Where every curl of `command` goes, when that is plain to see. `None`
/// when it is not: another program that fetches, an option that could lead
/// elsewhere (a proxy, a redirect, a file of addresses, another machine under
/// the name), a variable whose value the command does not show.
pub fn sent(command: &str) -> Option<Vec<Aim>> {
    const FLAGS: &str = "sSifkvgGIN";
    const TAKE: &str = "AbcdDeFHmoruwXyY";
    const LONG: &[&str] = &["silent", "show-error", "include", "head", "insecure", "verbose", "fail", "fail-with-body", "compressed", "globoff", "path-as-is", "get", "no-progress-meter", "no-buffer", "http1.1", "http2"];
    const LONG_TAKE: &[&str] = &[
        "data", "data-raw", "data-binary", "data-urlencode", "data-ascii", "form", "form-string", "json", "header", "user-agent", "referer", "cookie", "cookie-jar", "output", "write-out", "user", "max-time", "connect-timeout", "retry", "retry-delay", "request", "range",
    ];
    if ["_proxy", "_PROXY", "eval ", "source "].iter().any(|w| command.contains(w)) {
        return None;
    }
    let vars = variables(command);
    let mut out = Vec::new();
    let mut place = |word: &str| -> Option<()> {
        for (name, values) in vars.iter().filter(|(name, _)| word.contains(&format!("${name}")) || word.contains(&format!("${{{name}}}"))) {
            // Set in no way but those that were read.
            let set = regex::Regex::new(&format!(r"(?:^|[^$\w{{]){name}(?:[^\w]|$)")).ok()?.find_iter(command).count();
            let looped = regex::Regex::new(&format!(r"\bfor\s+{name}\s")).ok()?.find_iter(command).count();
            let known = if looped > 0 { looped == 1 && set == 1 } else { set == values.len() };
            if !known {
                return None;
            }
        }
        let all = filled(word, &vars);
        if all.len() >= 100 {
            return None;
        }
        for word in all {
            let aim = address(&word, true)?;
            aim.port?;
            push(&mut out, aim);
        }
        Some(())
    };
    let mut texts = vec![command.to_string()];
    texts.extend(crate::shell::inner_commands(command).into_iter().map(|i| i.text));
    for text in &texts {
        for segment in crate::shell::parse(text)? {
            let fetches = |w: &str| FETCHES.contains(&w.rsplit('/').next().unwrap_or(""));
            if !segment.words.iter().any(|w| fetches(w)) {
                continue;
            }
            let mut words = segment.words.iter().map(String::as_str).skip_while(|w| BEFORE.contains(w) || crate::shell::is_assignment(w));
            let mut program = words.next()?;
            if program == "timeout" {
                words.next()?;
                program = words.next()?;
            }
            if program.rsplit('/').next() != Some("curl") {
                return None;
            }
            while let Some(word) = words.next() {
                if let Some(long) = word.strip_prefix("--") {
                    let (name, value) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v)));
                    if name == "url" {
                        place(value.or_else(|| words.next())?)?;
                    } else if LONG_TAKE.contains(&name) {
                        value.or_else(|| words.next())?;
                    } else if !LONG.contains(&name) {
                        return None;
                    }
                } else if let Some(cluster) = word.strip_prefix('-') {
                    let rest = cluster.trim_start_matches(|c: char| FLAGS.contains(c));
                    if let Some(letter) = rest.chars().next() {
                        if !TAKE.contains(letter) {
                            return None;
                        }
                        if rest.len() == 1 {
                            words.next()?;
                        }
                    }
                } else {
                    place(word)?;
                }
            }
        }
    }
    Some(out)
}

/// Where any other program is sent: words that can only be addresses.
fn given(words: &[&str], vars: &BTreeMap<String, Vec<String>>, places: bool) -> Vec<Aim> {
    let mut out = Vec::new();
    for word in words {
        // `--url=http://…`, `TCP:host:port`.
        let word = word.strip_prefix('-').and_then(|w| w.split_once('=')).map_or(*word, |(_, v)| v);
        let word = word.strip_prefix("TCP:").or_else(|| word.strip_prefix("tcp:")).unwrap_or(word);
        if word.starts_with('-') || (places && std::path::Path::new(word).extension().is_some_and(|e| ["txt", "nse", "xml", "lst", "log", "json", "csv", "html"].iter().any(|x| e == *x)) && !word.contains("://")) {
            continue;
        }
        for mut aim in filled(word, vars).iter().filter_map(|w| address(w, places)) {
            aim.plain = false;
            push(&mut out, aim);
        }
    }
    out
}
