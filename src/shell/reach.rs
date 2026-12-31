//! What a command reaches: the programs it would run, in which folder, and
//! the files it would read, write or delete.
//!
//! The one answer to those questions for every guard (read-only checks,
//! edits without asking, protected files, deny rules, catastrophic
//! deletes), so that none of them judges a spelling: `cd ..; rm -rf ./x`,
//! `bash -c 'rm -rf ../x'` and `echo ../x | xargs rm -rf` reach the same
//! folder. [`reach`] follows folder changes in every form, variables the
//! command sets, wrappers (`sudo`, `env`), `bash -c`, `eval`, `xargs`,
//! `find -exec` and substitutions.
//!
//! Two readings of what it cannot know: [`Place::sure`] says a path is all
//! there is to it, which a guard needs before it lets a write through; the
//! paths themselves hold every likely reading, which a guard that looks for
//! harm goes by. Unknown stays unknown, and is asked about.

use super::{read_all, substitutions, Part, Segment};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// In a [`Val`]: glob characters the shell still expands, and a part that
/// is only known when the command runs.
const STAR: char = '\u{E02A}';
const ANY: char = '\u{E03F}';
const SET: char = '\u{E05B}';
const UNKNOWN: char = '\u{E0FF}';

/// Nested commands followed, readings kept of one word, folders kept, and
/// commands looked at in all: beyond them the rest counts as not followed.
const MAX_DEPTH: usize = 5;
/// Programs that run one another (`sudo env nohup …`) followed in a row.
const MAX_NESTED: usize = 16;
const MAX_READINGS: usize = 32;
const MAX_STEPS: usize = 20_000;

/// One reading of a word.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Val {
    text: String,
    /// Nothing outside the command decides it.
    sure: bool,
}

impl Val {
    fn sure(text: &str) -> Self {
        Val { text: text.to_string(), sure: true }
    }

    fn unknown() -> Self {
        Val { text: UNKNOWN.to_string(), sure: false }
    }

    fn is_known(&self) -> bool {
        !self.text.contains(UNKNOWN)
    }

    fn has_glob(&self) -> bool {
        self.text.contains([STAR, ANY, SET])
    }

    /// Its text, where that is certain before it runs.
    pub fn certain(&self) -> Option<&str> {
        (self.sure && self.is_known() && !self.has_glob()).then_some(self.text.as_str())
    }

    /// The word as it would be typed.
    pub fn plain(&self) -> String {
        self.text.chars().map(|c| match c { STAR => '*', ANY => '?', SET => '[', UNKNOWN => '\u{FFFD}', c => c }).collect()
    }
}

/// Where a command runs: every folder it may be in, and whether these are
/// all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    pub paths: Vec<PathBuf>,
    pub known: bool,
}

impl Dirs {
    fn one(path: &Path) -> Self {
        Dirs { paths: vec![path.to_path_buf()], known: true }
    }

    fn join(&mut self, other: &Dirs) {
        self.known &= other.known;
        for path in &other.paths {
            if !self.paths.contains(path) {
                self.paths.push(path.clone());
            }
        }
        if self.paths.len() > MAX_READINGS {
            self.paths.truncate(MAX_READINGS);
            self.known = false;
        }
    }
}

/// What a word names on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// Every path it may be, symlinks resolved.
    pub paths: Vec<PathBuf>,
    /// These are all, and nothing outside the command decides them.
    pub sure: bool,
    /// Folders whose whole contents it names (`dir/*`).
    pub contents: Vec<PathBuf>,
}

/// What reaches a program through a pipe, as far as that is known.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Fed {
    Nothing,
    /// `echo a b |`
    Words(Vec<Vec<Val>>),
    /// `find dir … |`: the folders, and which files in them.
    Files(Vec<Vec<Val>>, Picks),
    /// `curl … |`, also through filters.
    Download,
    Unknown,
}

/// The files a search hands on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Picks {
    /// Not all there are.
    some: bool,
    names: Vec<String>,
    left_out: Vec<String>,
}

/// One simple command as it runs: wrappers gone, variables filled in.
#[derive(Clone, Debug)]
pub struct Step {
    /// The program without its folder; empty where only a redirection is.
    pub program: String,
    /// The program and its arguments, each with every reading it may have.
    pub words: Vec<Vec<Val>>,
    pub dirs: Dirs,
    /// Operator and target of each redirection.
    pub redirects: Vec<(String, Vec<Val>)>,
    /// Program text given on the spot (`python3 -c`, a here-doc on stdin).
    pub code: Option<String>,
    /// More words arrive when it runs (`xargs`, `find -exec`).
    pub open_ended: bool,
    /// What substitutions in its words run.
    runs: Vec<String>,
    fed: Fed,
    said: Option<Arc<Said>>,
}

/// The text a step comes from, and the one that stands in.
#[derive(Debug)]
struct Said {
    text: String,
    within: Option<Arc<Said>>,
}

/// See the module's own words.
#[derive(Clone, Debug)]
pub struct Reach {
    pub steps: Vec<Step>,
    /// Folders and redirection targets of each segment, as [`super::parse`]
    /// numbers them.
    pub segments: Vec<(Dirs, Vec<Place>)>,
    /// More is nested in it than is followed: there may be further steps.
    pub cut: bool,
}

#[derive(Clone)]
struct Shell {
    dirs: Dirs,
    /// Every folder it was in so far: where `cd -` and `popd` may lead.
    seen: Dirs,
    moved: bool,
    vars: BTreeMap<String, Vec<Val>>,
    /// Something ran that may have set any variable (`source x`, `read`).
    others: bool,
}

/// Everything `command` reaches when it starts in `cwd`.
pub fn reach(command: &str, cwd: &Path) -> Reach {
    let mut walk = Walk { steps: Vec::new(), segments: Vec::new(), followed: true, nested: 0, cut: false, said: None };
    let mut shell = Shell { dirs: Dirs::one(cwd), seen: Dirs::one(cwd), moved: false, vars: BTreeMap::new(), others: false };
    walk.run(command, &mut shell, 0);
    Reach { steps: walk.steps, segments: walk.segments, cut: walk.cut }
}

struct Walk {
    steps: Vec<Step>,
    segments: Vec<(Dirs, Vec<Place>)>,
    followed: bool,
    /// Calls that are being followed, one inside the other.
    nested: usize,
    cut: bool,
    /// What is being read.
    said: Option<Arc<Said>>,
}

/// Words before a command that belong to the shell's grammar.
const KEYWORDS: &[&str] = &["then", "do", "else", "elif", "if", "while", "until", "!", "coproc", "{", "}", "fi", "done", "esac"];

/// `text` without the shell's own words before the command.
fn bare(text: &str) -> &str {
    let mut text = text.trim();
    while let Some((_, rest)) = text.split_once(char::is_whitespace).filter(|(word, _)| KEYWORDS.contains(word)) {
        text = rest.trim_start();
    }
    text
}

/// Takes the shell's own words off the front of `words` (`do`, `then !`,
/// `function f {`), and the variables set after them (`do X=1 make`), which
/// it returns. `inside`: such a word stood before `words` already.
fn without_grammar(words: &mut Vec<Vec<Val>>, inside: bool) -> Vec<(String, Vec<Val>)> {
    let text = |at: usize| words.get(at).filter(|w| w.len() == 1).map_or("", |w| w[0].text.as_str());
    let mut at = 0;
    loop {
        at += match text(at) {
            "function" => 2,
            "coproc" if text(at + 2) == "{" => 2,
            word if KEYWORDS.contains(&word) => 1,
            _ => break,
        };
    }
    at = at.min(words.len());
    let mut set = Vec::new();
    while let Some(word) = words.get(at).filter(|w| (inside || at > 0) && super::is_assignment(&w[0].text)) {
        let vals: Vec<Val> = word.iter().filter_map(|v| Some(Val { text: v.text.split_once('=')?.1.to_string(), sure: v.sure })).collect();
        if let Some((name, _)) = word[0].text.split_once('=') {
            set.push((name.to_string(), vals));
        }
        at += 1;
    }
    words.drain(..at);
    set
}

/// Programs that take text and pass it on.
const FILTERS: &[&str] = &["cat", "tee", "grep", "sed", "awk", "tr", "head", "tail", "gunzip", "zcat", "gzip", "base64", "xz", "bzip2", "openssl", "sort", "uniq", "pv", "tac", "dos2unix"];
const DOWNLOADS: &[&str] = &["curl", "wget", "aria2c", "fetch", "http", "https", "xh", "curlie"];
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh", "ash", "mksh", "fish", "csh", "tcsh"];

fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// The language whose text `program -c`/`-e` takes, and that option.
fn code_option(program: &str) -> Option<&'static [&'static str]> {
    let name = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    Some(match name {
        "python" | "pypy" => &["-c"],
        "node" | "nodejs" | "bun" | "deno" => &["-e", "--eval", "-p", "--print", "eval"],
        "perl" | "ruby" | "lua" | "osascript" | "Rscript" => &["-e", "-E"],
        "php" => &["-r"],
        "awk" | "gawk" | "mawk" | "nawk" => &[],
        _ => return None,
    })
}

/// The commands program text starts: its strings, where it runs any
/// (`os.system("…")`, `subprocess.run(["rm", "x"])`, backquotes).
fn commands_in(code: &str) -> Vec<String> {
    if !["system", "popen", "Popen", "exec", "spawn", "subprocess", "`", "%x", "sh("].iter().any(|word| code.contains(word)) {
        return Vec::new();
    }
    let mut strings: Vec<(String, usize, usize)> = Vec::new();
    let mut chars = code.char_indices();
    while let Some((at, quote)) = chars.next() {
        if !matches!(quote, '"' | '\'' | '`') {
            continue;
        }
        let mut text = String::new();
        while let Some((end, c)) = chars.next() {
            match c {
                '\\' => text.extend(chars.next().map(|(_, c)| c)),
                c if c == quote => {
                    strings.push((std::mem::take(&mut text), at, end));
                    break;
                }
                c => text.push(c),
            }
        }
    }
    // A list of words is one command.
    let mut out: Vec<String> = Vec::new();
    let mut last = usize::MAX;
    for (text, from, to) in strings.into_iter().filter(|(text, ..)| !text.is_empty()) {
        let listed = last < from && code[last + 1..from].trim_matches(|c: char| c.is_whitespace() || c == '[') == ",";
        let full = out.len() >= 64;
        match out.last_mut().filter(|_| listed) {
            Some(line) => {
                line.push(' ');
                line.push_str(&format!("'{}'", text.replace('\'', "'\\''")));
            }
            None if full => break,
            None => out.push(text),
        }
        last = to;
    }
    out
}

/// `text` runs something that fetches from the network.
fn downloads(text: &str) -> bool {
    read_all(text).0.iter().any(|s| s.words.iter().take(3).any(|w| DOWNLOADS.contains(&base(w))))
}

impl Walk {
    fn run(&mut self, text: &str, shell: &mut Shell, depth: usize) {
        if depth > MAX_DEPTH || self.steps.len() > MAX_STEPS {
            (self.followed, self.cut) = (false, true);
            return;
        }
        let (segments, followed) = read_all(text);
        self.followed &= followed;
        shell.others |= !followed && text.contains("read");
        // The folder while an `&&` list still succeeds; `shell.dirs` holds
        // every one it may be in whatever failed.
        let mut chain = shell.dirs.clone();
        let mut open: Vec<(usize, Shell, Dirs)> = Vec::new();
        let mut loops = 0usize;
        let mut fed = Fed::Nothing;
        let within = self.said.clone();
        for (i, segment) in segments.iter().enumerate() {
            // As it was written, which a checker may read in another way.
            let written = text.get(segment.start..segment.end).unwrap_or(&segment.raw);
            self.said = Some(Arc::new(Said { text: bare(written).to_string(), within: within.clone() }));
            let scope = &segment.read.scope;
            let common = open.iter().zip(scope).take_while(|((id, ..), other)| id == *other).count();
            if open.len() > common {
                // A subshell ended: the folder and variables from before it.
                let (_, before, dirs) = open.drain(common..).next().unwrap();
                (*shell, chain) = (before, dirs);
            }
            open.extend(scope[common..].iter().map(|id| (*id, shell.clone(), chain.clone())));
            let before = if i == 0 { "" } else { segments[i - 1].op.as_str() };
            let piped = matches!(before, "|" | "|&");
            if !matches!(before, "&&" | "|" | "|&") {
                chain = shell.dirs.clone();
            }
            if !piped {
                fed = Fed::Nothing;
            }
            let alone = !piped && !matches!(segment.op.as_str(), "|" | "|&" | "&");
            let first = segment.words.first().map(String::as_str).unwrap_or("");
            let keyword = if matches!(first, "do" | "then" | "else") { segment.words.get(1).map(String::as_str).unwrap_or("") } else { first };
            loops += usize::from(matches!(keyword, "for" | "while" | "until" | "select"));
            fed = self.segment(segment, shell, &mut chain, fed, Spot { alone, looped: loops > 0, certain: before != "||", index: (depth == 0).then_some(i) }, depth);
            loops -= usize::from(first == "done" && loops > 0);
        }
        self.said = within;
        if let Some((_, before, _)) = open.into_iter().next() {
            *shell = before;
        }
    }

    /// One segment, in the folders of `chain`. Returns what it feeds the
    /// next one through a pipe.
    fn segment(&mut self, segment: &Segment, shell: &mut Shell, chain: &mut Dirs, fed: Fed, spot: Spot, depth: usize) -> Fed {
        let here = chain.clone();
        let read = &segment.read;
        let mut runs = Vec::new();
        for part in read.words.iter().chain(&read.assignments).chain(&read.targets).flatten().chain(read.group.iter().flat_map(|(_, word)| word)) {
            if let Part::Run(text) = part {
                runs.push(text.clone());
            }
            if let Part::Var { rest, .. } = part {
                runs.extend(substitutions(rest));
            }
        }
        runs.extend(read.bodies.iter().filter(|(_, quoted)| !quoted).flat_map(|(body, _)| substitutions(body)));
        for text in &runs {
            self.run(text, &mut Shell { dirs: here.clone(), ..shell.clone() }, depth + 1);
        }
        let look = Look { shell, dirs: &here };
        let targets: Vec<Vec<Val>> = read.targets.iter().map(|word| look.word(word)).collect();
        if spot.index.is_some() {
            self.segments.push((here.clone(), targets.iter().map(|vals| place(vals, &here)).collect()));
        }
        let mut redirects: Vec<(String, Vec<Val>)> = segment.redirects.iter().map(|(op, _)| op.clone()).zip(targets).collect();
        redirects.extend(read.group.iter().map(|(op, word)| (op.clone(), look.word(word))));
        let mut set: Vec<(String, Vec<Val>)> = read.assignments.iter().filter_map(|word| look.assignment(word)).collect();
        let mut words: Vec<Vec<Val>> = read.words.iter().flat_map(|word| look.words(word)).collect();
        set.extend(without_grammar(&mut words, false));
        if words.is_empty() {
            for (name, vals) in set {
                shell.set(&name, vals, spot.certain && !spot.looped);
            }
        }
        let head = words.first().map(|w| w[0].text.clone()).unwrap_or_default();
        if matches!(head.as_str(), "for" | "select") {
            let name = words.get(1).map(|w| w[0].text.clone()).unwrap_or_default();
            let mut vals: Vec<Val> = words.iter().skip(3).flatten().cloned().collect();
            vals.truncate(MAX_READINGS * 4);
            if vals.is_empty() {
                vals.push(Val::unknown());
            }
            shell.vars.insert(name, vals);
            return Fed::Unknown;
        }
        if head == "case" {
            return Fed::Unknown;
        }
        let input = read.bodies.last().map(|(body, _)| body.clone()).or_else(|| redirects.iter().find(|(op, _)| op.ends_with("<<<")).map(|(_, v)| v[0].plain()));
        let call = Call { words, dirs: here, redirects, runs, input, fed, open_ended: false, spot };
        self.call(call, shell, chain, depth)
    }

    /// A program with its arguments: wrappers taken off, what it runs
    /// itself followed.
    fn call(&mut self, call: Call, shell: &mut Shell, chain: &mut Dirs, depth: usize) -> Fed {
        if self.steps.len() > MAX_STEPS || depth > MAX_DEPTH || self.nested >= MAX_NESTED {
            (self.followed, self.cut) = (false, true);
            return Fed::Unknown;
        }
        self.nested += 1;
        let fed = self.follow(call, shell, chain, depth);
        self.nested -= 1;
        fed
    }

    fn follow(&mut self, mut call: Call, shell: &mut Shell, chain: &mut Dirs, depth: usize) -> Fed {
        // Several programs it may be (`for p in a b; do $p x; done`).
        let heads = call.words.first().cloned().unwrap_or_default();
        for other in heads.iter().skip(1).take(MAX_READINGS) {
            let mut words = call.words.clone();
            words[0] = vec![other.clone()];
            self.call(Call { words, ..call.clone() }, shell, chain, depth + 1);
        }
        if let Some(first) = call.words.first_mut() {
            first.truncate(1);
        }
        let head = heads.first().map(Val::plain).unwrap_or_default();
        let mut program = [base(&head).to_string()];
        meccha_sys::shell::as_known(&mut program);
        let [program] = program;
        let texts: Vec<String> = call.words.iter().skip(1).map(|w| w[0].plain()).collect();
        let args: Vec<&str> = texts.iter().map(String::as_str).collect();
        let mut step = Step {
            program: program.clone(),
            words: call.words.clone(),
            dirs: call.dirs.clone(),
            redirects: call.redirects.clone(),
            code: None,
            open_ended: call.open_ended,
            runs: call.runs.clone(),
            fed: call.fed.clone(),
            said: self.said.clone(),
        };
        if let Some(options) = code_option(&program) {
            step.code = if options.is_empty() {
                args.iter().find(|a| !a.starts_with('-')).map(|a| a.to_string())
            } else if let Some(at) = args.iter().position(|a| options.contains(a)) {
                args.get(at + 1).map(|a| a.to_string())
            } else if args.iter().all(|a| *a == "-" || a.starts_with('-')) {
                call.input.clone()
            } else {
                None
            };
        }
        let code = step.code.clone().unwrap_or_default();
        self.steps.push(step);
        for text in commands_in(&code) {
            let followed = self.followed;
            self.run(&text, &mut Shell { dirs: call.dirs.clone(), ..shell.clone() }, depth + 1);
            self.followed = followed;
        }
        let inside = |dirs: &Dirs, shell: &Shell| Shell { dirs: dirs.clone(), ..shell.clone() };
        let nested = |words: Vec<Vec<Val>>, open_ended: bool| Call { words, open_ended: call.open_ended || open_ended, spot: Spot { index: None, ..call.spot }, input: call.input.clone(), redirects: Vec::new(), runs: call.runs.clone(), dirs: call.dirs.clone(), fed: call.fed.clone() };
        match program.as_str() {
            "cd" | "pushd" | "popd" | "chdir" => {
                self.change(&program, &call, shell, chain);
                return Fed::Nothing;
            }
            "export" | "declare" | "typeset" | "local" | "readonly" => {
                for word in call.words.iter().skip(1) {
                    let vals: Vec<Val> = word.iter().filter_map(|v| Some(Val { text: v.text.split_once('=')?.1.to_string(), sure: v.sure })).collect();
                    if let Some((name, _)) = word[0].text.split_once('=').filter(|_| !vals.is_empty()) {
                        shell.set(name, vals, call.spot.certain);
                    }
                }
            }
            "unset" | "read" | "mapfile" | "readarray" | "getopts" => {
                for name in &args {
                    shell.vars.insert(name.to_string(), vec![Val::unknown()]);
                }
            }
            "source" | "." => shell.others = true,
            "eval" => {
                let (mut dirs, text) = (call.dirs.clone(), args.join(" "));
                std::mem::swap(&mut shell.dirs, &mut dirs);
                self.run(&text, shell, depth + 1);
                std::mem::swap(&mut shell.dirs, &mut dirs);
                *chain = dirs.clone();
                shell.dirs.join(&dirs);
                shell.others |= text.contains('\u{FFFD}');
            }
            "trap" => {
                if let Some(text) = args.iter().find(|a| !a.starts_with('-')) {
                    self.run(text, &mut inside(&call.dirs, shell), depth + 1);
                }
            }
            "xargs" | "parallel" => {
                let mut at = 0;
                let mut mark = None;
                while at < args.len() && args[at].starts_with('-') {
                    let a = args[at];
                    if let Some(own) = a.strip_prefix("-I").filter(|own| !own.is_empty()) {
                        mark = Some(own.to_string());
                    } else if a == "-I" || a == "--replace" {
                        mark = Some(args.get(at + 1).unwrap_or(&"{}").to_string());
                    } else if a == "-i" {
                        mark = Some("{}".into());
                    }
                    let takes_value = matches!(a, "-I" | "-n" | "-P" | "-d" | "-E" | "-L" | "-s" | "-a" | "-j" | "--arg-file" | "--delimiter" | "--max-args" | "--max-lines" | "--max-procs" | "--max-chars" | "--process-slot-var");
                    at += 1 + usize::from(takes_value);
                }
                let mut rest: Vec<Vec<Val>> = call.words.get(at + 1..).unwrap_or(&[]).to_vec();
                if rest.is_empty() {
                    rest.push(vec![Val::sure("echo")]);
                }
                let fed: Vec<Vec<Val>> = match (&call.fed, &call.input) {
                    (Fed::Files(_, picks), _) if picks.some => vec![vec![Val::unknown()]],
                    (Fed::Words(words) | Fed::Files(words, _), _) => words.clone(),
                    (_, Some(text)) => text.split_whitespace().map(|w| vec![Val::sure(w)]).collect(),
                    _ => Vec::new(),
                };
                let mark = mark.or_else(|| rest.iter().any(|w| w[0].text == "{}").then(|| "{}".to_string()));
                match mark.filter(|_| !fed.is_empty()) {
                    Some(mark) => {
                        for word in &mut rest {
                            if word[0].text.contains(&mark) {
                                *word = fed.iter().flatten().take(MAX_READINGS).map(|v| Val { text: word[0].text.replace(&mark, &v.text), sure: false }).collect();
                            }
                        }
                    }
                    None => rest.extend(fed),
                }
                self.call(nested(rest, true), &mut inside(&call.dirs, shell), &mut call.dirs.clone(), depth);
            }
            "find" | "fd" | "fdfind" => {
                let roots = find_roots(&program, &call.words);
                let picks = picks(&program, &args);
                let mut at = 0;
                while at < args.len() {
                    if matches!(args[at], "-exec" | "-execdir" | "-ok" | "-okdir" | "-x" | "--exec" | "-X" | "--exec-batch") {
                        let end = args[at + 1..].iter().position(|w| *w == ";" || *w == "+").map_or(args.len(), |p| at + 1 + p);
                        let mut words: Vec<Vec<Val>> = call.words[at + 2..end + 1].to_vec();
                        // A search for some names only reaches those files.
                        let found: Vec<Val> = if picks.some { vec![Val::unknown()] } else { roots.iter().flatten().cloned().collect() };
                        let marked = words.iter().any(|w| w[0].text.contains("{}"));
                        for word in &mut words {
                            if word[0].text == "{}" {
                                *word = found.clone();
                            } else if word[0].text.contains("{}") {
                                word[0] = Val { text: word[0].text.replace("{}", &UNKNOWN.to_string()), sure: false };
                            }
                        }
                        if !marked && program != "find" {
                            words.push(found);
                        }
                        words.retain(|w| !w.is_empty());
                        self.call(Call { fed: Fed::Files(roots.clone(), picks.clone()), ..nested(words, true) }, &mut inside(&call.dirs, shell), &mut call.dirs.clone(), depth);
                        at = end;
                    }
                    at += 1;
                }
                return Fed::Files(roots, picks);
            }
            p if SHELLS.contains(&p) => {
                let mut at = 0;
                let (mut script, mut given) = (None, false);
                while let Some(a) = args.get(at) {
                    if a.starts_with('-') && !a.starts_with("--") && a.contains('c') {
                        // Options may stand between `-c` and its text.
                        script = args.iter().enumerate().skip(at + 1).find(|(_, w)| !w.starts_with('-')).map(|(i, _)| i);
                        given = true;
                        break;
                    }
                    if matches!(*a, "-O" | "+O" | "-o" | "+o" | "--rcfile" | "--init-file") {
                        at += 1;
                    } else if !a.starts_with(['-', '+']) {
                        given = true;
                        break;
                    } else if a.starts_with("-s") || *a == "-" {
                        break;
                    }
                    at += 1;
                }
                let mut child = inside(&call.dirs, shell);
                if let Some(at) = script {
                    let rest = call.words.get(at + 3..).unwrap_or(&[]);
                    for (n, word) in rest.iter().enumerate() {
                        child.vars.insert((n + 1).to_string(), word.clone());
                    }
                    let all: Vec<Val> = rest.iter().flatten().take(MAX_READINGS).cloned().collect();
                    if !all.is_empty() {
                        child.vars.insert("@".into(), all.clone());
                        child.vars.insert("*".into(), all);
                    }
                    self.run(args[at], &mut child, depth + 1);
                } else if !given {
                    // It reads its commands from what is fed to it.
                    match (&call.input, &call.fed) {
                        (Some(text), _) => self.run(text, &mut child, depth + 1),
                        (None, Fed::Words(words)) => self.run(&words.iter().map(|w| w[0].plain()).collect::<Vec<_>>().join(" "), &mut child, depth + 1),
                        _ => {}
                    }
                }
            }
            "watch" | "su" | "runuser" | "script" | "flock" if args.iter().any(|a| matches!(*a, "-c" | "--command")) => {
                if let Some(text) = args.iter().skip_while(|a| !matches!(**a, "-c" | "--command")).nth(1) {
                    self.run(text, &mut inside(&call.dirs, shell), depth + 1);
                }
            }
            p => {
                if let Some(at) = wrapped_at(p, &args) {
                    let mut rest: Vec<Vec<Val>> = call.words[at + 1..].to_vec();
                    if p == "time" {
                        without_grammar(&mut rest, true);
                    }
                    let mut dirs = call.dirs.clone();
                    if let Some(to) = args[..at].iter().position(|a| matches!(*a, "-C" | "--chdir" | "-D")).and_then(|i| call.words.get(i + 2)) {
                        dirs = moved_to(to, &call.dirs);
                    }
                    // `env -S 'rm -rf x'`: one text, split into words.
                    if p == "env" && args[..at].iter().any(|a| a.starts_with("-S") || a.starts_with("--split-string")) {
                        self.run(&args.iter().skip_while(|a| !a.starts_with("-S") && !a.starts_with("--split-string")).map(|a| a.trim_start_matches("-S").trim_start_matches("--split-string").trim_start_matches('=')).collect::<Vec<_>>().join(" "), &mut inside(&call.dirs, shell), depth + 1);
                    }
                    if p == "watch" && rest.len() == 1 {
                        self.run(&rest[0][0].plain(), &mut inside(&call.dirs, shell), depth + 1);
                        rest.clear();
                    }
                    if !rest.is_empty() {
                        let mut inner = nested(rest, false);
                        inner.dirs = dirs;
                        return if matches!(p, "command" | "builtin") {
                            self.call(inner, shell, chain, depth)
                        } else {
                            let mut own = inside(&inner.dirs, shell);
                            let mut chain = inner.dirs.clone();
                            self.call(inner, &mut own, &mut chain, depth)
                        };
                    }
                }
            }
        }
        match program.as_str() {
            "echo" | "printf" => Fed::Words(call.words.iter().skip(1).filter(|w| !w[0].text.starts_with('-') && !w[0].text.contains('%')).cloned().collect()),
            "ls" => {
                let named: Vec<Vec<Val>> = call.words.iter().skip(1).filter(|w| !w[0].text.starts_with('-')).cloned().collect();
                Fed::Files(if named.is_empty() { vec![vec![Val::sure(&STAR.to_string())]] } else { named }, Picks::default())
            }
            p if DOWNLOADS.contains(&p) => Fed::Download,
            p if FILTERS.contains(&p) => match call.fed {
                Fed::Nothing | Fed::Unknown if call.runs.iter().any(|text| downloads(text)) => Fed::Download,
                Fed::Download => Fed::Download,
                Fed::Words(words) if p == "cat" || p == "tee" => Fed::Words(words),
                _ => Fed::Unknown,
            },
            _ => Fed::Unknown,
        }
    }

    /// `cd`, `pushd` and `popd` in every form.
    fn change(&mut self, program: &str, call: &Call, shell: &mut Shell, chain: &mut Dirs) {
        let mut words = call.words.iter().skip(1).skip_while(|w| w[0].text.len() > 1 && w[0].text.starts_with('-') && w[0].text[1..].chars().all(|c| "LPe@n-".contains(c)));
        let mut to = match (program, words.next()) {
            ("popd", _) | ("pushd", None) => earlier(shell),
            (_, None) => match shell.vars.get("HOME") {
                Some(vals) => moved_to(vals, &call.dirs),
                None => Dirs::one(&crate::config::home_dir()),
            },
            (_, Some(word)) if matches!(word[0].text.as_str(), "-" | "") || program == "pushd" && word[0].text.starts_with(['+', '-']) => earlier(shell),
            (_, Some(word)) => {
                let searched = shell.vars.contains_key("CDPATH") || std::env::var_os("CDPATH").is_some_and(|v| !v.is_empty());
                let mut to = moved_to(word, &call.dirs);
                to.known &= !searched || word[0].text.starts_with(['/', '.']);
                to
            }
        };
        // Each round of a loop starts where the last one ended.
        if call.spot.looped && call.spot.index.is_some() || call.spot.looped && call.words.get(1).is_none_or(|w| !w[0].text.starts_with('/')) {
            to.known = false;
        }
        if !call.spot.alone {
            return; // a pipe or `&` gives it a shell of its own
        }
        shell.seen.join(&to);
        shell.moved = true;
        // It works for certain when the folder is there and nothing before
        // it in the command could have changed that.
        let calm = ["cd", "pushd", "pwd", "echo", "printf", "ls", "cat", "export", "set", "true", "test", "["];
        let sure = to.known && call.spot.certain && to.paths.iter().all(|p| p.join(".").is_dir()) && self.steps.iter().all(|s| calm.contains(&s.program.as_str()));
        if sure { shell.dirs = to.clone() } else { shell.dirs.join(&to) }
        *chain = to;
    }
}

/// Where a segment stands among the others.
#[derive(Clone, Copy)]
struct Spot {
    /// In the shell itself, not in a pipe or the background.
    alone: bool,
    looped: bool,
    /// Not after `||`.
    certain: bool,
    index: Option<usize>,
}

#[derive(Clone)]
struct Call {
    words: Vec<Vec<Val>>,
    dirs: Dirs,
    redirects: Vec<(String, Vec<Val>)>,
    runs: Vec<String>,
    /// Its here-doc or here-string.
    input: Option<String>,
    fed: Fed,
    open_ended: bool,
    spot: Spot,
}

/// Where `cd -` and `popd` may lead: anywhere it has been.
fn earlier(shell: &Shell) -> Dirs {
    Dirs { known: shell.seen.known && shell.moved, ..shell.seen.clone() }
}

/// The folders `cd word` leads to from `dirs`, by name (a shell keeps the
/// name of a link it went through).
fn moved_to(word: &[Val], dirs: &Dirs) -> Dirs {
    let mut out = Dirs { paths: Vec::new(), known: true };
    for val in word {
        if !val.is_known() {
            out.known = false;
            continue;
        }
        out.known &= val.sure && !val.has_glob() && (meccha_sys::path::is_rooted(&val.text) || dirs.known);
        for dir in &dirs.paths {
            for path in expand(&val.text, dir) {
                let path = crate::config::normalize_path(&path);
                if !out.paths.contains(&path) {
                    out.paths.push(path);
                }
            }
            if out.paths.len() > MAX_READINGS {
                out.known = false;
                break;
            }
        }
    }
    if out.paths.is_empty() {
        out.paths = dirs.paths.clone();
        out.known = false;
    }
    out
}

/// The position after the options of a wrapper: of the program it runs.
fn wrapped_at(program: &str, args: &[&str]) -> Option<usize> {
    // Options that take the next word, and words before the command.
    let (with_value, skip): (&[&str], usize) = match program {
        "sudo" | "doas" => (&["-u", "-g", "-C", "-D", "-h", "-p", "-r", "-t", "-U", "-T", "-R", "--user", "--group", "--chdir", "--prompt"], 0),
        "env" => (&["-u", "--unset", "-C", "--chdir", "-S", "--split-string"], 0),
        "nice" => (&["-n", "--adjustment"], 0),
        "ionice" => (&["-c", "-n", "-p", "--class", "--classdata"], 0),
        "timeout" => (&["-s", "--signal", "-k", "--kill-after"], 1),
        "stdbuf" => (&["-i", "-o", "-e"], 0),
        "chrt" => (&["-T", "-P", "-D"], 1),
        "taskset" | "flock" | "chroot" => (&["-w", "--timeout", "-E"], 1),
        "watch" => (&["-n", "--interval"], 0),
        "strace" | "ltrace" => (&["-o", "-e", "-p", "-s", "-u", "-E"], 0),
        "command" if args.first().is_some_and(|a| matches!(*a, "-v" | "-V")) => return None,
        "exec" => (&["-a"], 0),
        "command" | "nohup" | "time" | "builtin" | "setsid" | "unbuffer" | "busybox" | "caffeinate" | "winpty" => (&["-f", "-o"], 0),
        _ => return None,
    };
    let with_value = if program == "time" || program == "strace" || !matches!(program, "command" | "nohup" | "builtin" | "setsid" | "unbuffer" | "busybox" | "caffeinate" | "winpty") { with_value } else { &[] };
    let mut at = 0;
    while let Some(a) = args.get(at) {
        if with_value.contains(a) {
            at += 2;
        } else if a.len() > 1 && a.starts_with('-') || (matches!(program, "env" | "sudo" | "doas") && super::is_assignment(a)) {
            at += 1;
        } else {
            break;
        }
    }
    Some(at + skip).filter(|at| *at <= args.len())
}

/// The folders `find` starts in (the working folder when it names none).
fn find_roots(program: &str, words: &[Vec<Val>]) -> Vec<Vec<Val>> {
    let args = words.iter().skip(1);
    let mut roots: Vec<Vec<Val>> = if program == "find" {
        args.skip_while(|w| matches!(w[0].text.as_str(), "-L" | "-P" | "-H")).take_while(|w| !w[0].text.starts_with(['-', '(', '!'])).cloned().collect()
    } else {
        args.filter(|w| !w[0].text.starts_with('-')).skip(1).cloned().collect()
    };
    if roots.is_empty() {
        roots.push(vec![Val::sure(".")]);
    }
    roots
}

fn picks(program: &str, args: &[&str]) -> Picks {
    let mut out = Picks { some: program == "find" && narrowed(args), ..Default::default() };
    if program == "find" {
        for (i, pair) in args.windows(2).enumerate().filter(|(_, w)| matches!(w[0], "-name" | "-iname" | "-path" | "-ipath")) {
            let negated = i > 0 && matches!(args[i - 1], "!" | "-not") || args.get(i + 2) == Some(&"-prune");
            let name = pair[1].trim_start_matches("./").trim_start_matches("*/").trim_end_matches("/*").to_string();
            if negated { out.left_out.push(name) } else if pair[0].ends_with("name") { out.names.push(name) }
        }
        return out;
    }
    // `fd pattern`, `fd -e rs`: a pattern or an ending.
    let pattern = args.iter().find(|a| !a.starts_with('-')).is_some_and(|a| !matches!(*a, "." | ".*" | ""));
    let mut ending = false;
    for pair in args.windows(2).filter(|w| matches!(w[0], "-e" | "--extension")) {
        out.names.push(format!("*.{}", pair[1].trim_start_matches('.')));
        ending = true;
    }
    out.some = pattern || ending;
    out
}

/// A search that picks some files out, rather than taking all there are.
fn narrowed(args: &[&str]) -> bool {
    const PICKS: &[&str] = &[
        "-name", "-iname", "-path", "-ipath", "-wholename", "-iwholename", "-regex", "-iregex", "-lname", "-empty", "-size", "-newer", "-mtime", "-mmin", "-atime", "-amin",
        "-ctime", "-cmin", "-inum", "-samefile", "-links", "-user", "-nouser", "-perm", "-newermt",
    ];
    let any = |pattern: &str| pattern.chars().all(|c| matches!(c, '*' | '.' | '/' | '?'));
    args.iter().enumerate().any(|(i, a)| {
        let negated = i > 0 && matches!(args[i - 1], "!" | "-not");
        PICKS.contains(a) && !negated && !args.get(i + 1).is_some_and(|v| matches!(*a, "-name" | "-iname" | "-path" | "-ipath" | "-wholename" | "-regex") && any(v))
    })
}

impl Shell {
    fn set(&mut self, name: &str, vals: Vec<Val>, certain: bool) {
        let slot = self.vars.entry(name.to_string()).or_default();
        // Which of its values is in force may depend on what succeeded.
        if slot.is_empty() && !certain {
            slot.push(Val::unknown());
        }
        for val in vals {
            if !slot.contains(&val) && slot.len() < MAX_READINGS {
                slot.push(val);
            }
        }
        slot.sort_by_key(|v| !v.is_known());
    }
}

/// Words read with the variables of one shell in one place.
struct Look<'a> {
    shell: &'a Shell,
    dirs: &'a Dirs,
}

/// A reading in the making: finished fields, the open one, and whether
/// anything was put into that.
#[derive(Clone)]
struct Draft {
    fields: Vec<String>,
    open: String,
    any: bool,
    sure: bool,
}

impl Look<'_> {
    /// `name=value`, split.
    fn assignment(&self, word: &[Part]) -> Option<(String, Vec<Val>)> {
        let mut parts = word.to_vec();
        let Some(Part::Bare(first)) = parts.first_mut() else { return None };
        let (name, value) = first.split_once('=')?;
        let (name, value) = (name.to_string(), value.to_string());
        *first = value;
        if let Some(Part::List(text)) = parts.last() {
            let (segments, _) = read_all(text);
            let vals = segments.iter().flat_map(|s| &s.read.words).flat_map(|w| self.words(w)).flatten().take(MAX_READINGS).collect();
            return Some((name, vals));
        }
        Some((name, self.word(&parts)))
    }

    /// The readings of a word that stays one word.
    fn word(&self, parts: &[Part]) -> Vec<Val> {
        let mut out: Vec<Val> = braces(parts).iter().flat_map(|parts| self.drafts(parts)).map(|d| {
            let mut text = d.fields.join(" ");
            if !text.is_empty() && d.any {
                text.push(' ');
            }
            Val { text: text + &d.open, sure: d.sure }
        }).collect();
        out.dedup();
        out.truncate(MAX_READINGS);
        if out.is_empty() {
            out.push(Val::sure(""));
        }
        out
    }

    /// The words the shell makes of one: several after `{a,b}` or a
    /// variable with spaces, each with its readings.
    fn words(&self, parts: &[Part]) -> Vec<Vec<Val>> {
        let mut out = Vec::new();
        for parts in braces(parts) {
            let drafts: Vec<(Vec<String>, bool)> = self.drafts(&parts).into_iter().map(|mut d| {
                if d.any {
                    d.fields.push(d.open);
                }
                (d.fields, d.sure)
            }).collect();
            if drafts.iter().all(|(fields, _)| fields.len() == 1) {
                let mut vals: Vec<Val> = drafts.into_iter().map(|(mut fields, sure)| Val { text: fields.remove(0), sure }).collect();
                vals.dedup();
                out.extend((!vals.is_empty()).then_some(vals));
            } else {
                out.extend(drafts.into_iter().flat_map(|(fields, sure)| fields.into_iter().map(move |text| vec![Val { text, sure }])));
            }
        }
        out
    }

    fn drafts(&self, parts: &[Part]) -> Vec<Draft> {
        let mut all = vec![Draft { fields: Vec::new(), open: String::new(), any: false, sure: true }];
        for (i, part) in parts.iter().enumerate() {
            match part {
                Part::Bare(text) => {
                    let (home, rest) = if i == 0 { self.tilde(text, parts.len() == 1) } else { (None, text.as_str()) };
                    let rest: String = rest.chars().map(glob_mark).collect();
                    if let Some(vals) = home {
                        all = cross(&all, &vals, true);
                    }
                    for draft in &mut all {
                        draft.open.push_str(&rest);
                        draft.any |= !rest.is_empty();
                    }
                }
                Part::Quoted(text) => {
                    for draft in &mut all {
                        draft.open.push_str(text);
                        draft.any = true;
                    }
                }
                Part::Var { name, rest, quoted } => all = cross(&all, &self.variable(name, rest), *quoted),
                Part::Run(text) => all = cross(&all, &self.output(text), true),
                Part::List(_) => all = cross(&all, &[Val::unknown()], true),
            }
        }
        all
    }

    /// `~`, `~+`, `~-` and `~name` at the start of a word.
    fn tilde<'b>(&self, text: &'b str, whole: bool) -> (Option<Vec<Val>>, &'b str) {
        let Some(rest) = text.strip_prefix('~') else { return (None, text) };
        let (who, tail) = match rest.find('/') {
            Some(at) => rest.split_at(at),
            None if whole => (rest, ""),
            // `~"x"` and `~$USER` are not expanded that way.
            None => return (None, text),
        };
        let home = crate::config::home_dir();
        let vals = match who {
            "" => self.shell.vars.get("HOME").cloned().unwrap_or_else(|| vec![Val::sure(&home.to_string_lossy())]),
            "+" => self.folders(),
            "-" => vec![Val::unknown()],
            name if home.file_name().is_some_and(|n| n.to_string_lossy() == name) => vec![Val { text: home.to_string_lossy().to_string(), sure: false }],
            _ => vec![Val::unknown()],
        };
        (Some(vals), tail)
    }

    fn folders(&self) -> Vec<Val> {
        self.dirs.paths.iter().map(|d| Val { text: d.to_string_lossy().to_string(), sure: self.dirs.known }).collect()
    }

    /// The values `${name…}` may have.
    fn variable(&self, name: &str, rest: &str) -> Vec<Val> {
        let own = self.shell.vars.get(name).cloned();
        let set = own.is_some();
        let mut vals = own.unwrap_or_else(|| match name {
            "PWD" => self.folders(),
            "HOME" => vec![Val { text: crate::config::home_dir().to_string_lossy().to_string(), sure: false }],
            "" | "OLDPWD" | "RANDOM" | "REPLY" => vec![Val::unknown()],
            name if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') => vec![Val::unknown()],
            name => match std::env::var(name) {
                Ok(value) => vec![Val { text: value, sure: false }],
                // Not set anywhere we can see: nothing stands there.
                Err(_) if !self.shell.others => vec![Val { text: String::new(), sure: false }],
                Err(_) => vec![Val::unknown()],
            },
        });
        let bare = rest.trim_start_matches(':');
        let word = |text: &str| Val { text: text.strip_prefix("~").filter(|t| t.is_empty() || t.starts_with('/')).map(|t| format!("{}{t}", crate::config::home_dir().display())).unwrap_or_else(|| text.to_string()), sure: false };
        match bare.chars().next() {
            None => {}
            Some('-' | '=') => {
                if vals.iter().any(|v| v.text.is_empty() || !v.is_known()) {
                    vals.push(word(&bare[1..]));
                }
                vals.retain(|v| !v.text.is_empty());
            }
            Some('?') => vals.retain(|v| !v.text.is_empty()),
            Some('+') => vals = vec![word(&bare[1..]), Val { text: String::new(), sure: false }],
            Some(sign @ ('%' | '#')) if !rest.starts_with(':') => {
                let cut = bare.trim_start_matches(sign);
                if cut.contains(['*', '?', '[', '$', '`', '"', '\'', '\\']) {
                    vals = vec![Val::unknown()];
                } else {
                    for val in &mut vals {
                        let less = if sign == '%' { val.text.strip_suffix(cut) } else { val.text.strip_prefix(cut) };
                        val.text = less.unwrap_or(&val.text).to_string();
                    }
                }
            }
            Some('[') if matches!(bare, "[@]" | "[*]" | "[0]") => {}
            _ => vals = vec![Val::unknown()],
        }
        let _ = set;
        vals
    }

    /// What `$(…)` prints, where that is plain to see.
    fn output(&self, text: &str) -> Vec<Val> {
        let (segments, _) = read_all(text);
        if let [segment] = segments.as_slice() {
            match segment.words.first().map(String::as_str) {
                Some("pwd") => return self.folders().into_iter().map(|v| Val { sure: false, ..v }).collect(),
                // The program itself, wherever it is.
                Some("which") if segment.words.len() == 2 && !segment.words[1].contains(['$', '`']) => return vec![Val { text: segment.words[1].clone(), sure: false }],
                Some("command") if segment.words.len() == 3 && segment.words[1] == "-v" && !segment.words[2].contains(['$', '`']) => return vec![Val { text: segment.words[2].clone(), sure: false }],
                Some("echo") if segment.words.len() == 2 && segment.redirects.is_empty() && !text.contains("$(") && !text.contains('`') => {
                    return self.word(&segment.read.words[1]).into_iter().map(|v| Val { sure: false, ..v }).collect();
                }
                _ => {}
            }
        }
        vec![Val::unknown()]
    }
}

fn glob_mark(c: char) -> char {
    match c {
        '*' => STAR,
        '?' => ANY,
        '[' => SET,
        c => c,
    }
}

/// Every draft with every value put behind it. Outside quotes a value's
/// spaces separate words and its `*` is a glob.
fn cross(drafts: &[Draft], vals: &[Val], quoted: bool) -> Vec<Draft> {
    let mut out = Vec::new();
    for draft in drafts {
        for val in vals {
            if out.len() >= MAX_READINGS {
                let last: &mut Draft = out.last_mut().unwrap();
                last.sure = false;
                return out;
            }
            let mut draft = draft.clone();
            draft.sure &= val.sure;
            if quoted {
                draft.open.push_str(&val.text);
                draft.any = true;
            } else {
                for c in val.text.chars() {
                    if c.is_whitespace() {
                        if draft.any {
                            draft.fields.push(std::mem::take(&mut draft.open));
                            draft.any = false;
                        }
                    } else {
                        draft.open.push(glob_mark(c));
                        draft.any = true;
                    }
                }
            }
            out.push(draft);
        }
    }
    out
}

/// `{a,b}` and `{1..3}` outside quotes: the words they stand for.
fn braces(parts: &[Part]) -> Vec<Vec<Part>> {
    if !parts.iter().any(|p| matches!(p, Part::Bare(text) if text.contains('{'))) {
        return vec![parts.to_vec()];
    }
    // One item per bare character, one per other part.
    let items: Vec<Part> = parts.iter().flat_map(|p| match p {
        Part::Bare(text) => text.chars().map(|c| Part::Bare(c.to_string())).collect(),
        other => vec![other.clone()],
    }).collect();
    let mut out = Vec::new();
    spread(items, &mut out, 0);
    out.iter().map(|items| {
        let mut word: Vec<Part> = Vec::new();
        for item in items {
            match (word.last_mut(), item) {
                (Some(Part::Bare(run)), Part::Bare(c)) => run.push_str(c),
                _ => word.push(item.clone()),
            }
        }
        word
    }).collect()
}

fn spread(items: Vec<Part>, out: &mut Vec<Vec<Part>>, depth: usize) {
    let is = |item: &Part, c: &str| matches!(item, Part::Bare(text) if text == c);
    if out.len() < 256 && depth < 12 {
        for open in (0..items.len()).filter(|i| is(&items[*i], "{")) {
            let mut level = 0;
            let mut commas = Vec::new();
            let mut close = None;
            for (i, item) in items.iter().enumerate().skip(open) {
                if is(item, "{") {
                    level += 1;
                } else if is(item, "}") {
                    level -= 1;
                    if level == 0 {
                        close = Some(i);
                        break;
                    }
                } else if level == 1 && is(item, ",") {
                    commas.push(i);
                }
            }
            let Some(close) = close else { continue };
            let mut choices: Vec<Vec<Part>> = Vec::new();
            if commas.is_empty() {
                let text: String = items[open + 1..close].iter().map(|p| if let Part::Bare(c) = p { c.as_str() } else { "\0" }).collect();
                let Some((from, to)) = text.split_once("..") else { continue };
                let to = to.split("..").next().unwrap_or(to);
                match (from.parse::<i64>(), to.parse::<i64>()) {
                    (Ok(a), Ok(b)) => choices.extend((a.min(b)..=a.max(b)).take(64).map(|n| vec![Part::Bare(n.to_string())])),
                    _ => choices.push(vec![Part::Run(String::new())]),
                }
            } else {
                let mut from = open + 1;
                for at in commas.into_iter().chain([close]) {
                    choices.push(items[from..at].to_vec());
                    from = at + 1;
                }
            }
            for choice in choices {
                let word = items[..open].iter().cloned().chain(choice).chain(items[close + 1..].iter().cloned()).collect();
                spread(word, out, depth + 1);
            }
            return;
        }
    }
    if out.len() < 256 {
        out.push(items);
    }
}

/// The paths `text` names from `dir`, globs expanded against what is there.
fn expand(text: &str, dir: &Path) -> Vec<PathBuf> {
    let full = if meccha_sys::path::is_rooted(text) { meccha_sys::path::native(text) } else { dir.join(text) };
    if !text.contains([STAR, ANY, SET]) {
        return vec![full];
    }
    // The root it is under: on Windows with its drive.
    let mut found = vec![full.components().take_while(|c| !matches!(c, std::path::Component::Normal(_))).collect::<PathBuf>()];
    let mut looked = 0;
    for part in full.components().filter_map(|c| match c {
        std::path::Component::Normal(name) => Some(name.to_string_lossy().to_string()),
        std::path::Component::ParentDir => Some("..".to_string()),
        _ => None,
    }) {
        if !part.contains([STAR, ANY, SET]) {
            found.iter_mut().for_each(|p| p.push(&part));
            continue;
        }
        let pattern = pattern_of(&part);
        let mut next = Vec::new();
        for at in &found {
            for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
                looked += 1;
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') == pattern.starts_with('.') && crate::permissions::wildcard_match(&pattern, &name) {
                    next.push(at.join(&name));
                }
                if looked > 20_000 {
                    break;
                }
            }
        }
        found = next;
    }
    if found.is_empty() {
        // Nothing matches: the shell leaves the word as it is.
        found.push(PathBuf::from(full.to_string_lossy().chars().map(|c| match c { STAR => '*', ANY => '?', SET => '[', c => c }).collect::<String>()));
    }
    found
}

/// A glob as [`crate::permissions::wildcard_match`] reads it: `[…]` is any
/// one character.
fn pattern_of(part: &str) -> String {
    let mut out = String::new();
    let mut chars = part.chars();
    while let Some(c) = chars.next() {
        match c {
            STAR => out.push('*'),
            ANY => out.push('?'),
            SET => {
                chars.by_ref().find(|c| *c == ']');
                out.push('?');
            }
            c => out.push(c),
        }
    }
    out
}

/// Where the readings of a word lead from `dirs`.
pub fn place(vals: &[Val], dirs: &Dirs) -> Place {
    let mut out = Place { sure: !vals.is_empty(), ..Default::default() };
    for val in vals {
        if !val.is_known() {
            out.sure = false;
            continue;
        }
        let absolute = meccha_sys::path::is_rooted(&val.text);
        out.sure &= val.sure && !val.has_glob() && !val.text.is_empty() && (absolute || dirs.known);
        for dir in dirs.paths.iter().take(if absolute { 1 } else { usize::MAX }) {
            for path in expand(&val.text, dir) {
                let path = crate::security::paths::resolve_real(&path);
                if !out.paths.contains(&path) {
                    out.paths.push(path);
                }
            }
            // `dir/*`, `dir/.*`: everything in it.
            let (parent, last) = val.text.trim_end_matches('/').rsplit_once('/').map_or(("", val.text.as_str()), |(p, l)| (if p.is_empty() || p.ends_with(':') { &val.text[..=p.len()] } else { p }, l));
            if last.contains(STAR) && last.chars().all(|c| matches!(c, STAR | ANY | SET | '.' | '!' | '^' | ']')) {
                for path in expand(parent, dir) {
                    out.contents.push(crate::security::paths::resolve_real(&path));
                }
            }
        }
    }
    out
}

// ── What a step does to files ───────────────────────────────────────────────

/// What a step does with a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Read,
    Write,
    Delete,
    /// Deletes it with whatever lies below.
    DeleteTree,
    /// Changes owner or permissions of it and whatever lies below.
    OwnTree,
}

/// Programs that see only the names they are given, or make what they name.
const NAMES_ONLY: &[&str] = &[
    "", "echo", "printf", "cd", "pushd", "popd", "chdir", "mkdir", "touch", "rm", "rmdir", "unlink", "trash", "trash-put", "test", "[", "[[", "stat", "ls", "chmod", "chown", "chgrp", "basename",
    "dirname", "realpath", "readlink", "du", "df", "true", "false", "export", "declare", "local", "readonly", "typeset", "unset", "read", "set", "which", "type", "kill", "sleep", "find", "fd",
    "fdfind", "tree", "eza", "exa", "sudo", "doas", "env", "command", "exec", "nohup", "time", "timeout", "nice", "xargs", "eval", "trap", "watch", "setsid", "wait", "exit", "return", "alias", "shred",
];

/// Programs that search a folder, and whether they do so unasked.
const SEARCHES: &[(&str, bool)] = &[("grep", false), ("egrep", false), ("fgrep", false), ("rg", true), ("ag", true), ("ack", true), ("cp", false), ("tar", true), ("zip", false), ("rsync", true), ("scp", false), ("7z", true)];

/// Programs whose arguments are their own subcommands, files or text, and
/// the subcommands that run what follows them.
const TOOLS: &[&str] = &[
    "git", "hg", "svn", "jj", "gh", "glab", "cargo", "rustup", "npm", "pnpm", "yarn", "bun", "pip", "pip3", "pipx", "uv", "poetry", "conda", "mamba", "gem", "bundle", "composer", "go", "dotnet", "swift", "deno", "brew", "apt", "apt-get", "dnf",
    "yum", "pacman", "apk", "snap", "flatpak", "port", "nix", "docker", "podman", "kubectl", "helm", "terraform", "aws", "gcloud", "az", "make", "cmake", "ninja", "meson", "gradle", "mvn", "gcc", "g++", "cc", "clang", "clang++", "rustc", "javac", "java", "tsc",
    "pytest", "jest", "vitest", "eslint", "prettier", "ruff", "black", "mypy", "systemctl", "service", "journalctl", "psql", "mysql", "sqlite3", "redis-cli", "ffmpeg", "ffprobe", "convert", "magick", "blender", "jq", "yq", "vim", "vi", "nvim", "nano", "code", "open",
    "xdg-open", "less", "more", "man", "diff", "patch", "cmp", "file", "whereis", "ps", "pkill", "pgrep", "killall", "mv", "ln", "install", "dd", "unzip", "wc", "cut", "paste", "join", "comm", "expr", "seq", "date", "jobs", "fg", "bg", "shift", "return", "break", "continue",
    "for", "case", "select", "in", "source", ".", ":", "let", "getopts", "mapfile", "readarray", "shopt", "ulimit", "umask", "printenv", "host", "dig", "nslookup", "ping",
];
const RUNNING: &[&str] = &["exec", "run", "dlx", "foreach", "--exec", "-x"];

impl Step {
    /// The smallest text it comes from that stands in `command` letter for
    /// letter.
    pub fn written_in(&self, command: &str) -> Option<&str> {
        let mut said = self.said.as_deref();
        while let Some(one) = said {
            if !one.text.is_empty() && command.contains(&one.text) {
                return Some(&one.text);
            }
            said = one.within.as_deref();
        }
        None
    }

    /// Where another command may begin among the arguments: behind a
    /// program nobody here knows (`runner -v git push`), and behind a
    /// subcommand that runs what follows it (`uv run git push`). `begins`
    /// says which programs matter.
    pub fn commands_behind(&self, begins: &dyn Fn(&str) -> bool) -> Vec<String> {
        let program = self.program.as_str();
        let runs = |word: &str| SHELLS.contains(&word) || matches!(word, "eval" | "xargs" | "parallel" | "find" | "fd") || wrapped_at(word, &["x", "x"]).is_some();
        let known = |list: &[&str]| list.contains(&program);
        if program.is_empty() || self.program_unknown() || known(NAMES_ONLY) || known(FILTERS) || known(DOWNLOADS) || runs(program) || code_option(program).is_some() || SEARCHES.iter().any(|(name, _)| *name == program) {
            return Vec::new();
        }
        let mut out: Vec<String> = Vec::new();
        for line in self.lines().iter().take(8) {
            let from = if known(TOOLS) {
                match line.iter().position(|word| RUNNING.contains(&word.as_str())) {
                    Some(at) => at + 1,
                    None => continue,
                }
            } else if super::is_read_only(&super::quoted(line)) {
                continue;
            } else {
                1
            };
            for (at, word) in line.iter().enumerate().skip(from).take(64) {
                let text = if word.contains(char::is_whitespace) {
                    word.clone()
                } else if begins(base(word)) || runs(base(word)) {
                    super::quoted(&line[at..])
                } else {
                    continue;
                };
                if !out.contains(&text) {
                    out.push(text);
                }
            }
        }
        out
    }

    /// The program (without its folder) and its arguments as text.
    pub fn line(&self) -> Vec<String> {
        [self.program.clone()].into_iter().chain(self.args()).collect()
    }

    /// The same, where a word has several
    /// readings, one line per reading.
    pub fn lines(&self) -> Vec<Vec<String>> {
        let first = self.line();
        let mut out = vec![first.clone()];
        for (i, word) in self.words.iter().enumerate().skip(1) {
            for other in word.iter().skip(1) {
                let mut line = first.clone();
                line[i] = other.plain();
                out.push(line);
            }
        }
        out.truncate(MAX_READINGS * 4);
        out
    }

    fn args(&self) -> Vec<String> {
        self.words.iter().skip(1).map(|w| w[0].plain()).collect()
    }

    fn at(&self, vals: &[Val]) -> Place {
        place(vals, &self.dirs)
    }

    /// Every place it touches by name, and how.
    pub fn touches(&self) -> Vec<(Act, Place)> {
        let mut out = Vec::new();
        for (op, target) in &self.redirects {
            let core = op.trim_start_matches(|c: char| c.is_ascii_digit());
            if super::writes_to(op, &target[0].plain()) {
                out.push((Act::Write, self.at(target)));
            }
            if matches!(core, "<" | "<>") {
                out.push((Act::Read, self.at(target)));
            }
        }
        if self.program.is_empty() {
            return out;
        }
        let args = self.args();
        let has = |flags: &[&str]| args.iter().any(|a| flags.iter().any(|f| flag_is(a, f)));
        let (operands, valued) = split_options(&self.words[1..]);
        let act = |out: &mut Vec<(Act, Place)>, act: Act, words: &[&Vec<Val>]| out.extend(words.iter().map(|w| (act, self.at(w))));
        let own_name = |of: &[Val], into: &[Val]| -> Vec<Val> {
            let name = base(of[0].text.trim_end_matches('/')).to_string();
            into.iter().map(|v| Val { text: format!("{}/{name}", v.text), sure: v.sure && of[0].sure && !of[0].has_glob() }).collect()
        };
        let program = self.program.as_str();
        match program {
            "tee" | "touch" | "mkdir" | "truncate" | "sponge" | "patch" | "ed" | "ex" | "vi" | "vim" | "nvim" | "nano" | "mkfifo" | "setfacl" => act(&mut out, Act::Write, &operands),
            "chmod" | "chown" | "chgrp" => {
                let kind = if has(&["-R", "--recursive"]) { Act::OwnTree } else { Act::Write };
                act(&mut out, kind, operands.get(1..).unwrap_or(&[]));
            }
            "gio" if args.first().is_some_and(|a| a == "trash") => act(&mut out, Act::Delete, operands.get(1..).unwrap_or(&[])),
            "rm" | "srm" | "shred" | "unlink" | "rmdir" | "trash" | "trash-put" => {
                let kind = if program == "rm" && has(&["-r", "-R", "--recursive"]) || program.starts_with("trash") { Act::DeleteTree } else { Act::Delete };
                act(&mut out, kind, &operands);
            }
            "cp" | "install" | "ln" | "mv" | "rsync" => {
                let into = valued.iter().find(|(flag, _)| matches!(flag.as_str(), "-t" | "--target-directory")).map(|(_, v)| *v);
                let (from, to): (Vec<&Vec<Val>>, Option<&Vec<Val>>) = match into {
                    Some(to) => (operands.iter().copied().filter(|w| *w != to).collect(), Some(to)),
                    None => (operands.split_last().map(|(_, rest)| rest.to_vec()).unwrap_or_default(), operands.last().copied()),
                };
                if let Some(to) = to {
                    let whole = program == "rsync" && args.iter().any(|a| a.starts_with("--del"));
                    out.push((if whole { Act::DeleteTree } else { Act::Write }, self.at(to)));
                    out.extend(from.iter().map(|of| (Act::Write, self.at(&own_name(of, to)))));
                }
                if program == "mv" {
                    act(&mut out, Act::DeleteTree, &from);
                }
            }
            "dd" => {
                for word in &operands {
                    for (key, kind) in [("of=", Act::Write), ("if=", Act::Read)] {
                        if let Some(text) = word[0].text.strip_prefix(key) {
                            out.push((kind, self.at(&[Val { text: text.to_string(), sure: word[0].sure }])));
                        }
                    }
                }
            }
            "sed" | "perl" | "ruby" | "yq" | "clang-format" | "autopep8" if args.iter().any(|a| in_place(program, a)) => act(&mut out, Act::Write, &operands),
            "gofmt" | "goimports" | "shfmt" | "prettier" | "biome" | "eslint" | "stylelint" | "ruff" | "npx" | "rubocop" if has(&["-w", "--write", "--fix"]) => act(&mut out, Act::Write, &operands),
            "black" | "isort" | "rustfmt" | "yapf" if !has(&["--check", "--diff"]) => act(&mut out, Act::Write, &operands),
            "git" => {
                let (sub, rest) = git_call(&self.words);
                if matches!(sub.as_str(), "checkout" | "restore" | "rm" | "mv") {
                    act(&mut out, Act::Write, &rest.iter().filter(|w| !w[0].text.starts_with('-')).collect::<Vec<_>>());
                }
                if sub == "clean" && rest.iter().any(|w| w[0].text.contains('d')) {
                    let named: Vec<&Vec<Val>> = rest.iter().filter(|w| !w[0].text.starts_with('-')).collect();
                    if named.is_empty() {
                        out.push((Act::DeleteTree, Place { paths: self.dirs.paths.clone(), sure: false, contents: Vec::new() }));
                    }
                    act(&mut out, Act::DeleteTree, &named);
                }
            }
            "find" | "fd" | "fdfind" => {
                let texts: Vec<&str> = args.iter().map(String::as_str).collect();
                if texts.contains(&"-delete") {
                    let kind = if narrowed(&texts) { Act::Delete } else { Act::DeleteTree };
                    out.extend(find_roots(program, &self.words).iter().map(|w| (kind, self.at(w))));
                }
                for pair in self.words.windows(2).filter(|w| w[0][0].text.starts_with("-fprint") || w[0][0].text == "-fls") {
                    out.push((Act::Write, self.at(&pair[1])));
                }
            }
            "tar" | "unzip" | "bsdtar" => {
                out.extend(valued.iter().filter(|(f, _)| matches!(f.as_str(), "-C" | "--directory" | "-d")).map(|(_, v)| (Act::Write, self.at(v))));
            }
            _ => {}
        }
        // `-o file`, `--output=file`.
        out.extend(valued.iter().filter(|(flag, _)| matches!(flag.as_str(), "-o" | "--output" | "--out" | "-out" | "-O" | "--output-document" | "--output-file")).map(|(_, v)| (Act::Write, self.at(v))));
        if let Some(code) = &self.code {
            let changes = ["write", "'w", "\"w", "'a", "\"a", "r+", "unlink", "remove", "rename", "replace", "truncate", "copy", "move", "rmtree", "touch", "chmod", "dump", "save", ">"].iter().any(|m| code.contains(m));
            for name in named_in(code) {
                let at = self.at(&[Val { text: name, sure: false }]);
                if changes {
                    out.push((Act::Write, at.clone()));
                }
                out.push((Act::Read, at));
            }
            if ["rmtree", "rmSync", "rmdirSync", "rm_rf", "rm_r", "remove_tree", "rimraf"].iter().any(|call| code.contains(call)) {
                let home = crate::config::home_dir().to_string_lossy().to_string();
                for name in code.split(['"', '\'', '`', '(', ')', ',', ' ']) {
                    let name = match name { "~" | "Path.home" | "Path.home()" | "os.homedir" | "homedir" => home.clone(), "/" => name.to_string(), n if n.contains('/') || n == ".." => n.to_string(), _ => continue };
                    out.push((Act::DeleteTree, self.at(&[Val { text: name, sure: false }])));
                }
            }
        }
        if !NAMES_ONLY.contains(&program) {
            for word in self.words.iter().skip(1) {
                for val in word.iter().filter(|v| v.is_known()) {
                    for text in names_in(&val.text) {
                        // Prose (a commit message) names a file only when there is one.
                        let prose = text.contains(char::is_whitespace);
                        let at = self.at(&[Val { text, sure: false }]);
                        if !prose || at.paths.iter().any(|p| p.exists()) {
                            out.push((Act::Read, at));
                        }
                    }
                }
            }
        }
        out
    }

    /// Whether a recursive search also looks into hidden files, and into
    /// those a `.gitignore` names.
    pub fn searches_all(&self) -> (bool, bool) {
        let args = self.args();
        let has = |flags: &[&str]| args.iter().any(|a| flags.iter().any(|f| flag_is(a, f)));
        let unrestricted: usize = args.iter().map(|a| if a == "--unrestricted" { 1 } else if a.starts_with('-') && !a.starts_with("--") { a.matches('u').count() } else { 0 }).sum();
        match self.program.as_str() {
            "rg" => (has(&["--hidden", "-."]) || unrestricted > 1, has(&["--no-ignore"]) || unrestricted > 0),
            "ag" => (has(&["--hidden"]) || unrestricted > 0, unrestricted > 0),
            // Only what git tracks.
            "git" => (true, false),
            _ => (true, true),
        }
    }

    /// The program itself is only known when it runs.
    pub fn program_unknown(&self) -> bool {
        self.program.contains('\u{FFFD}')
    }

    /// Its words, where every one is certain before it runs, the program is
    /// given by its name alone, and nothing more arrives.
    pub fn certain(&self) -> Option<Vec<String>> {
        if self.open_ended || !self.runs.is_empty() || !self.dirs.known || !self.is_bare() {
            return None;
        }
        self.words.iter().map(|word| match word.as_slice() {
            [one] => one.certain().map(str::to_string),
            _ => None,
        }).collect()
    }

    /// A program that does nothing but what its words say, to files that are
    /// known: no code of anybody else's runs, and no link is made.
    pub fn plain(&self) -> bool {
        const PLAIN: &[&str] = &[
            "", "echo", "printf", "mkdir", "touch", "rm", "rmdir", "ls", "cat", "head", "tail", "wc", "grep", "tr", "cut", "cd", "pwd", "test", "[", "true", "false", "sleep", "seq", "basename", "dirname", "stat", "du", "df", "date", "tee", ":",
        ];
        let named = self.words.first().is_none_or(|w| w.iter().all(|v| v.sure && PLAIN.contains(&v.text.as_str())));
        named && self.runs.is_empty() && !self.open_ended && self.code.is_none() && self.dirs.known && self.touches().iter().all(|(act, place)| *act == Act::Read || place.sure && place.contents.is_empty())
    }

    /// Deletes all it is handed, folders and everything below included, for
    /// a reason that is not a search's own narrowing.
    pub fn deletes_all_found(&self) -> bool {
        self.open_ended && !matches!(&self.fed, Fed::Files(_, picks) if picks.some)
    }

    /// Every path it removes.
    pub fn deletes(&self) -> Vec<PathBuf> {
        let removes = |act: &Act| matches!(act, Act::Delete | Act::DeleteTree);
        // `mv` gives its files another place, `git` clears its own.
        let counts = !matches!(self.program.as_str(), "mv" | "git" | "rsync");
        self.touches().into_iter().filter(|(act, _)| counts && removes(act)).flat_map(|(_, place)| place.paths).collect()
    }

    /// The folders it searches or takes along as a whole, by name.
    pub fn searches(&self) -> Vec<Place> {
        let args = self.args();
        let program = self.program.as_str();
        if let (true, Fed::Files(roots, _)) = (self.open_ended && !NAMES_ONLY.contains(&program), &self.fed) {
            return roots.iter().map(|w| self.at(w)).collect();
        }
        let here = || vec![Place { paths: self.dirs.paths.clone(), sure: self.dirs.known, contents: Vec::new() }];
        if program == "git" {
            let (sub, _) = git_call(&self.words);
            return if matches!(sub.as_str(), "grep" | "archive") { here() } else { Vec::new() };
        }
        let Some((_, unasked)) = SEARCHES.iter().find(|(name, _)| *name == program) else { return Vec::new() };
        let recursive = |a: &String| flag_is(a, "-r") || flag_is(a, "-R") || flag_is(a, "--recursive") || flag_is(a, "--dereference-recursive") || program == "cp" && (flag_is(a, "-a") || flag_is(a, "--archive"));
        if !unasked && !args.iter().any(recursive) {
            return Vec::new();
        }
        let (operands, _) = split_options(&self.words[1..]);
        let searcher = matches!(program, "grep" | "egrep" | "fgrep" | "rg" | "ag" | "ack");
        let named = operands.iter().skip(usize::from(searcher && !args.iter().any(|a| a == "-e" || a == "-f" || a == "--files" || a.starts_with("--regexp") || a.starts_with("--file"))));
        let places: Vec<Place> = named.map(|w| self.at(w)).collect();
        // Fed through a pipe, a searcher reads that.
        if places.is_empty() && searcher { if self.fed == Fed::Nothing { here() } else { Vec::new() } } else { places }
    }

    /// Names its options leave out of a search, and names they keep it to.
    pub fn search_names(&self) -> (Vec<String>, Vec<String>) {
        let args = self.args();
        let (mut out, mut only) = (Vec::new(), Vec::new());
        for (i, a) in args.iter().enumerate() {
            let value = |name: &str| a.strip_prefix(&format!("{name}=")).map(str::to_string).or_else(|| (a == name).then(|| args.get(i + 1).cloned()).flatten());
            for name in ["--exclude-dir", "--exclude", "--ignore", "--ignore-dir"] {
                out.extend(value(name).map(|v| v.trim_matches('/').to_string()));
            }
            only.extend(value("--include"));
            for name in ["-g", "--glob", "--iglob"] {
                match value(name).as_deref().map(|v| (v.strip_prefix('!'), v)) {
                    Some((Some(v), _)) => out.push(v.trim_end_matches("/**").trim_matches('/').to_string()),
                    Some((None, v)) => only.push(v.to_string()),
                    None => {}
                }
            }
        }
        if let (true, Fed::Files(_, picks)) = (self.open_ended, &self.fed) {
            only.extend(picks.names.iter().cloned());
            out.extend(picks.left_out.iter().cloned());
        }
        (out, only)
    }

    /// It runs what was just fetched, unseen.
    pub fn runs_download(&self) -> bool {
        let args = self.args();
        let interpreter = SHELLS.contains(&self.program.as_str()) || code_option(&self.program).is_some_and(|o| !o.is_empty());
        let fetched = self.runs.iter().any(|text| downloads(text));
        match self.program.as_str() {
            "eval" | "source" | "." => fetched,
            _ if interpreter => {
                let script = args.iter().position(|a| !a.starts_with('-') || a == "-c" || a.starts_with("--eval") || a == "-e" || a == "-m" || a == "-r");
                match script.map(|at| args[at].as_str()) {
                    // `bash <(curl …)`, `sh -c "$(curl …)"`.
                    Some(at) => fetched && (at.starts_with('\u{FFFD}') || SHELLS.contains(&self.program.as_str())),
                    None => self.fed == Fed::Download || fetched,
                }
            }
            _ => false,
        }
    }
}

/// `command` mentions a program that fetches from the network.
pub fn names_download(command: &str) -> bool {
    command.split(|c: char| !c.is_alphanumeric()).any(|word| DOWNLOADS.contains(&word))
}

/// What a step does with files from the network.
impl Step {
    /// Its program is given by name alone.
    pub fn is_bare(&self) -> bool {
        self.words.first().is_some_and(|w| !w[0].text.contains('/'))
    }

    /// The first address it fetches from.
    pub fn address(&self) -> Option<String> {
        if !DOWNLOADS.contains(&self.program.as_str()) {
            return None;
        }
        self.addresses().first().map(|val| val.plain())
    }

    fn addresses(&self) -> Vec<Val> {
        const OTHERS: &[&str] = &["-x", "--proxy", "-e", "--referer", "-H", "--header", "-d", "--data", "--data-raw", "--data-binary", "-A", "--user-agent", "-u", "--user", "-X", "--request"];
        let texts = self.words.windows(2).filter(|w| !OTHERS.contains(&w[0][0].text.as_str())).map(|w| w[1][0].clone());
        let (full, rest): (Vec<Val>, Vec<Val>) = texts.filter(|v| !v.text.starts_with('-') && !v.text.contains(char::is_whitespace)).partition(|v| v.text.contains("://"));
        if !full.is_empty() {
            return full;
        }
        // `curl -O get.example.com/x.sh`
        rest.into_iter().filter(|v| v.text.split_once('/').is_some_and(|(host, _)| host.trim_matches('.').contains('.'))).collect()
    }

    /// Each file it saves from the network, and its address where that is
    /// in the same step (not for `curl … | tee file`).
    pub fn saves(&self) -> Vec<(Place, Option<String>)> {
        let program = self.program.as_str();
        let fetches = DOWNLOADS.contains(&program);
        if !fetches && self.fed != Fed::Download {
            return Vec::new();
        }
        let address = self.address();
        let mut out = Vec::new();
        if fetches {
            // The letters that name the file and the folder, and whether
            // the file takes its name from the address.
            let (file, folder, mut named) = match program {
                "wget" => ('O', "-P", true),
                "aria2c" => ('o', "-d", true),
                _ => ('o', "", false),
            };
            let mut files: Vec<Val> = Vec::new();
            let mut dir = None;
            for (i, word) in self.words.iter().enumerate().skip(1) {
                let val = &word[0];
                let next = || self.words.get(i + 1).map(|w| w[0].clone());
                let joined = |text: &str| Val { text: text.to_string(), sure: val.sure };
                if let Some(long) = val.text.strip_prefix("--") {
                    let (name, value) = long.split_once('=').map_or((long, None), |(name, value)| (name, Some(joined(value))));
                    match name {
                        "output" | "output-document" | "out" => files.extend(value.or_else(next)),
                        "output-dir" | "directory-prefix" | "dir" => dir = value.or_else(next),
                        "remote-name" | "remote-name-all" | "download" => named = true,
                        "spider" => named = false,
                        _ => {}
                    }
                } else if !folder.is_empty() && val.text.starts_with(folder) {
                    dir = if val.text.len() > 2 { Some(joined(&val.text[2..])) } else { next() };
                } else if let Some(letters) = val.text.strip_prefix('-') {
                    match letters.split_once(file) {
                        Some((before, rest)) if before.chars().all(|c| c.is_ascii_alphabetic()) => files.extend(if rest.is_empty() { next() } else { Some(joined(rest)) }),
                        _ => named |= program == "curl" && letters.contains('O') || matches!(program, "http" | "https" | "xh") && letters.contains('d'),
                    }
                }
            }
            if files.is_empty() && named {
                files.extend(self.addresses().iter().map(|val| {
                    let path = val.text.split([ANY, '?', '#']).next().unwrap_or("");
                    let path = path.split_once("://").map_or(path, |(_, rest)| rest);
                    let name = path.split_once('/').map_or("", |(_, path)| base(path));
                    Val { text: if name.is_empty() { "index.html".to_string() } else { name.to_string() }, sure: false }
                }));
            }
            let within = |val: &Val| match &dir {
                Some(dir) if !val.text.starts_with('/') => Val { text: format!("{}/{}", dir.text, val.text), sure: false },
                _ => val.clone(),
            };
            out.extend(files.iter().filter(|val| val.text != "-").map(|val| self.at(&[within(val)])));
        } else if self.program == "tee" {
            out.extend(split_options(&self.words[1..]).0.into_iter().map(|word| self.at(word)));
        }
        if !fetches || out.is_empty() {
            out.extend(self.replaces());
        }
        out.into_iter().map(|place| (place, address.clone())).collect()
    }

    /// Files whose text is what this step prints.
    pub fn replaces(&self) -> Vec<Place> {
        let prints = |op: &str| matches!(op, ">" | ">|" | "1>" | "&>" | ">>" | "1>>");
        self.redirects.iter().filter(|(op, target)| prints(op) && super::writes_to(op, &target[0].plain())).map(|(_, target)| self.at(target)).collect()
    }

    /// Files it gives another place or name: from where, and to where.
    pub fn carries(&self) -> Vec<(Place, Place)> {
        if !matches!(self.program.as_str(), "cp" | "mv" | "install" | "ln" | "rsync") {
            return Vec::new();
        }
        let (operands, valued) = split_options(&self.words[1..]);
        let into = valued.iter().find(|(flag, _)| matches!(flag.as_str(), "-t" | "--target-directory")).map(|(_, v)| *v);
        let Some(to) = into.or(operands.last().copied()) else { return Vec::new() };
        let mut out = Vec::new();
        for of in operands.iter().filter(|of| **of != to) {
            let name = base(of[0].text.trim_end_matches('/')).to_string();
            let inside: Vec<Val> = to.iter().map(|v| Val { text: format!("{}/{name}", v.text), sure: false }).collect();
            out.extend([(self.at(of), self.at(to)), (self.at(of), self.at(&inside))]);
        }
        out
    }

    /// The files it runs as programs, by path: itself, or the script handed
    /// to an interpreter. And whether it takes its commands from a pipe.
    pub fn starts(&self) -> (Vec<Place>, bool) {
        const VALUED: &[&str] = &["-o", "+o", "-O", "+O", "--rcfile", "--init-file", "-W", "-X", "-r", "--require", "-I", "--import", "--loader", "-cp", "-classpath"];
        const GIVEN: &[&str] = &["-c", "-e", "-E", "--eval", "-p", "--print", "-m"];
        let mut out = Vec::new();
        let Some(first) = self.words.first() else { return (out, false) };
        if !self.is_bare() {
            out.push(self.at(first));
        }
        let program = self.program.as_str();
        let shell = SHELLS.contains(&program);
        let sources = matches!(program, "source" | ".");
        if !shell && !sources && program != "java" && code_option(program).is_none_or(|options| options.is_empty()) {
            return (out, false);
        }
        let mut at = 1;
        while let Some(word) = self.words.get(at) {
            let text = word[0].text.as_str();
            if text == "-jar" {
                out.extend(self.words.get(at + 1).map(|word| self.at(word)));
                return (out, false);
            }
            if shell && text.starts_with('-') && !text.starts_with("--") && text.contains('c') || !shell && GIVEN.contains(&text) {
                return (out, false);
            }
            if shell && text == "-s" || text == "-" {
                break;
            }
            if VALUED.contains(&text) {
                at += 2;
            } else if text.starts_with(['-', '+']) || matches!((program, text), ("deno" | "bun", "run")) {
                at += 1;
            } else {
                if program != "java" {
                    out.push(self.at(word));
                }
                return (out, false);
            }
        }
        let input: Vec<Place> = self.redirects.iter().filter(|(op, _)| op.trim_start_matches('0') == "<").map(|(_, target)| self.at(target)).collect();
        let piped = input.is_empty() && self.fed != Fed::Nothing && !sources;
        out.extend(input);
        (out, piped)
    }
}

/// `arg` is this option: a long one also shortened (`--recurs`), a letter
/// also among others (`-xrf`).
fn flag_is(arg: &str, flag: &str) -> bool {
    if flag.starts_with("--") {
        let name = arg.split('=').next().unwrap_or(arg);
        name.len() > 3 && name.starts_with("--") && flag.starts_with(name)
    } else {
        arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains(&flag[1..])
    }
}

/// `program` changes its files where they are.
fn in_place(program: &str, arg: &str) -> bool {
    let long = arg.len() > 3 && arg.starts_with("--") && ["--in-place", "--inplace"].iter().any(|f| f.starts_with(arg.split('=').next().unwrap_or(arg)));
    // Letters after one that takes a value belong to that value.
    let short = arg.starts_with('-') && !arg.starts_with("--") && arg[1..].split(|c| match program { "sed" => matches!(c, 'e' | 'f' | 'l'), "perl" | "ruby" => matches!(c, 'e' | 'I' | 'M' | 'F'), _ => false }).next().is_some_and(|s| s.contains('i'));
    long || short
}

/// The words that are not options, and the options with the word that
/// follows or is joined to each. Which options take one is not known here,
/// so such a word is an operand too.
fn split_options(words: &[Vec<Val>]) -> (Vec<&Vec<Val>>, Vec<(String, &Vec<Val>)>) {
    let mut operands = Vec::new();
    let mut valued = Vec::new();
    let mut done = false;
    for (i, word) in words.iter().enumerate() {
        let text = word[0].text.as_str();
        if !done && text == "--" {
            done = true;
        } else if !done && text.len() > 1 && text.starts_with('-') {
            if let Some(next) = words.get(i + 1) {
                // `-xzf file` and `-rt dir`: the last letter takes it.
                let name = if text.starts_with("--") || text.len() == 2 || text == "-out" { text.to_string() } else { format!("-{}", text.chars().next_back().unwrap_or('-')) };
                valued.push((name, next));
            }
        } else {
            operands.push(word);
        }
    }
    (operands, valued)
}

/// The names a word may hold: itself, `key=name`, `HEAD:name`, `@name`,
/// `-fname`.
fn names_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |name: &str| {
        let name = name.trim_start_matches('@');
        if !name.is_empty() && !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    };
    if let Some(option) = text.strip_prefix("--") {
        // What a search leaves out is not what it reads.
        option.split_once('=').into_iter().filter(|(name, _)| !name.contains("exclude") && !name.contains("ignore")).for_each(|(_, v)| add(v));
    } else if text.len() > 2 && text.starts_with('-') {
        text.char_indices().nth(2).into_iter().for_each(|(at, _)| add(&text[at..]));
    } else {
        add(text);
        text.split_once('=').into_iter().for_each(|(_, v)| add(v));
    }
    if let Some((_, v)) = text.rsplit_once(':') {
        add(v);
    }
    out
}

/// The strings in program text that may be file names.
fn named_in(code: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in code.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '(' | ')' | ',' | ';' | '<' | '>' | '[' | ']' | '{' | '}' | '=')) {
        let word = word.strip_prefix("~/").map(|rest| format!("{}/{rest}", crate::config::home_dir().display())).unwrap_or_else(|| word.to_string());
        if word.len() > 1 && word.contains(['.', '/']) && !word.ends_with('.') && out.len() < 256 && !out.contains(&word) {
            out.push(word);
        }
    }
    out
}

/// `git`'s subcommand and what follows it.
pub(crate) fn git_call(words: &[Vec<Val>]) -> (String, &[Vec<Val>]) {
    let mut at = 1;
    while let Some(word) = words.get(at) {
        let text = word[0].text.as_str();
        if matches!(text, "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--exec-path" | "--config-env" | "--super-prefix") {
            at += 2;
        } else if text.starts_with('-') {
            at += 1;
        } else {
            return (text.to_string(), &words[at + 1..]);
        }
    }
    (String::new(), &[])
}
