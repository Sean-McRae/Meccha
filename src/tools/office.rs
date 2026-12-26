//! Word, Excel, PowerPoint or LibreOffice drawing a file, where the machine
//! has them: theirs is the true look of it. They work on a copy, without
//! macros, and what the person has open in them is left alone.

use base64::Engine as _;
use meccha_office::Zip;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Words,
    Slides,
    Sheets,
}

/// What a program made of a file.
pub enum Drawn {
    Pdf(Vec<u8>),
    /// Slides by their number.
    Slides(Vec<(usize, Vec<u8>)>),
}

/// A program that drew, and what it drew.
pub struct True {
    pub by: &'static str,
    pub drawn: Drawn,
}

/// Programs this machine does not have, or that gave no answer.
static AWAY: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
/// One file at a time.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PATIENCE: Duration = Duration::from_secs(90);

/// The drawing of a program that is there. `Ok(None)` where there is none;
/// an error says why one that is there did not draw.
pub async fn draw(bytes: &[u8], ext: &str, kind: Kind, sheet: Option<&str>, slides: &[usize], side: u32, own: &Path) -> Result<Option<True>, String> {
    let name = match kind {
        Kind::Words => "Word",
        Kind::Slides => "PowerPoint",
        Kind::Sheets => "Excel",
    };
    let away = |n: &str| AWAY.lock().unwrap().contains(&n);
    let shell = powershell().filter(|_| !away(name));
    let libre = libre_office().filter(|_| !away("LibreOffice") && sheet.is_none());
    if shell.is_none() && libre.is_none() {
        return Ok(None);
    }
    // It would be fetched the moment the program opens the file.
    if let Some(from) = Zip::parse(bytes).ok().and_then(|z| reaches_out(&z)) {
        return Err(format!("it takes a part of itself from {from}, so no office program was asked to open it"));
    }
    let _turn = TURN.lock().await;
    let dir = Folder::new(own)?;
    let file = dir.0.join(format!("file.{ext}"));
    std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
    let mut why = None;
    if let Some(shell) = shell {
        match microsoft(&shell, name, kind, &file, sheet, slides, side, &dir.0).await {
            Ok(Some(drawn)) => return Ok(Some(True { by: name, drawn })),
            Ok(None) => AWAY.lock().unwrap().push(name),
            Err(e) => why = Some(format!("{name} did not draw it: {e}")),
        }
    }
    if let Some(program) = libre {
        match libreoffice(&program, kind, &file, &dir.0).await {
            Ok(pdf) => return Ok(Some(True { by: "LibreOffice", drawn: Drawn::Pdf(pdf) })),
            Err(e) => why = Some(format!("LibreOffice did not draw it: {e}")),
        }
    }
    why.map_or(Ok(None), Err)
}

/// A folder that is gone with this.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(under: &Path) -> Result<Folder, String> {
        let dir = under.join(format!("pages-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Folder(dir))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Another computer the file takes a part of itself from: a picture, a
/// template, data that is fetched on opening. A link to click is none.
fn reaches_out(zip: &Zip) -> Option<String> {
    let far = |target: &str| {
        let t = target.trim().to_ascii_lowercase().replace('\\', "/");
        let near = t.strip_prefix("file:///").map(|p| !p.starts_with('/')).unwrap_or(!t.contains("://") && !t.starts_with("//"));
        !near
    };
    let names: Vec<String> = zip.names().map(str::to_string).collect();
    for name in &names {
        if name.ends_with(".rels") {
            let Some(rels) = zip.tree(name) else { continue };
            for r in rels.children("Relationship") {
                let (kind, target) = (r.get("Type").unwrap_or(""), r.get("Target").unwrap_or(""));
                if r.get("TargetMode") == Some("External") && !["/hyperlink", "/externalLinkPath"].iter().any(|k| kind.ends_with(k)) && far(target) {
                    return Some(target.chars().take(120).collect());
                }
            }
        } else if name == "xl/connections.xml" && zip.text(name).is_some_and(|t| t.contains("refreshOnLoad=\"1\"") || t.contains("refreshOnLoad=\"true\"")) {
            return Some("a data connection".into());
        }
    }
    None
}

/// Tests say themselves when a program is to be opened.
fn left_alone() -> bool {
    cfg!(test) && std::env::var_os("MECCHA_TEST_OFFICE").is_none()
}

fn powershell() -> Option<PathBuf> {
    if left_alone() {
        return None;
    }
    if cfg!(windows) {
        return super::sandbox::which("powershell.exe");
    }
    let there = Path::new("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe");
    (cfg!(target_os = "linux") && there.is_file()).then(|| there.to_path_buf())
}

/// The path as Windows writes it.
fn windows_path(path: &Path) -> Option<String> {
    if cfg!(windows) {
        return Some(path.display().to_string());
    }
    let out = std::process::Command::new("wslpath").arg("-w").arg(path).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// What every script begins with: `T` reads a text, `$dir` is a folder of
/// its own on a Windows disk with the copy `$f` in it, and `New-Office`
/// starts a program and tells which processes are new.
const HEAD: &str = "$ErrorActionPreference='Stop';'pid '+$PID;\
function T($s){[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($s))};\
function New-Office($n,$p){if(-not (Test-Path ('Registry::HKEY_CLASSES_ROOT\\'+$n+'.Application'))){'none';exit};\
$was=@(Get-Process $p -EA 0|ForEach-Object{$_.Id});$script:shared=$was.Count -gt 0;$script:a=New-Object -ComObject ($n+'.Application');\
Get-Process $p -EA 0|Where-Object{$was -notcontains $_.Id}|ForEach-Object{'pid '+$_.Id}};\
$dir=[IO.Path]::Combine([IO.Path]::GetTempPath(),'meccha-'+[guid]::NewGuid());[void][IO.Directory]::CreateDirectory($dir);\
$in=T 'IN';$out=T 'OUT';$f=[IO.Path]::Combine($dir,[IO.Path]::GetFileName($in));$pdf=[IO.Path]::Combine($dir,'out.pdf');\
function Keep($p){[IO.File]::WriteAllBytes([IO.Path]::Combine($out,[IO.Path]::GetFileName($p)),[IO.File]::ReadAllBytes($p))};\
try{[IO.File]::WriteAllBytes($f,[IO.File]::ReadAllBytes($in));";
const TAIL: &str = "'done'}finally{for($i=0;$i -lt 20;$i++){try{[IO.Directory]::Delete($dir,$true);break}catch{Start-Sleep -Milliseconds 250}}}";

const WORD: &str = "New-Office 'Word' 'WINWORD';try{$a.Visible=$false;$a.DisplayAlerts=0;$a.AutomationSecurity=3;\
$d=$a.Documents.Open($f,$false,$true,$false);$d.ExportAsFixedFormat($pdf,17);$d.Close([ref]0)}finally{$a.Quit([ref]0)};Keep $pdf;";

// A sheet whose author set no print layout is shown with its letters and
// numbers, its lines, and its width on one page where that can be read.
const EXCEL: &str = "New-Office 'Excel' 'EXCEL';try{$a.Visible=$false;$a.DisplayAlerts=$false;$a.AskToUpdateLinks=$false;$a.EnableEvents=$false;$a.AutomationSecurity=3;\
$b=$a.Workbooks.Open($f,0,$true);$one=T 'SHEET';\
foreach($s in $b.Worksheets){try{$p=$s.PageSetup;if($p.Zoom -ne $false -and -not $p.PrintArea){$w=$s.UsedRange.Left+$s.UsedRange.Width;\
if($w -gt 560){$p.Orientation=2};$p.Zoom=$false;$p.FitToPagesWide=[int][Math]::Max(1,[Math]::Ceiling($w/1500));$p.FitToPagesTall=$false;$p.PrintHeadings=$true;$p.PrintGridlines=$true}}catch{}};\
if($one){$n=0;if([int]::TryParse($one,[ref]$n)){$s=$b.Sheets.Item($n)}else{$s=$b.Sheets.Item($one)};$s.ExportAsFixedFormat(0,$pdf)}else{$b.ExportAsFixedFormat(0,$pdf)};\
$b.Close($false)}finally{$a.Quit()};Keep $pdf;";

// PowerPoint runs once for everybody: where the person has it open, it stays
// open and as it was.
const POWERPOINT: &str = "New-Office 'PowerPoint' 'POWERPNT';$safe=$a.AutomationSecurity;try{$a.AutomationSecurity=3;\
$d=$a.Presentations.Open($f,-1,0,0);$c=$d.Slides.Count;$w=$d.PageSetup.SlideWidth;$h=$d.PageSetup.SlideHeight;$k=SIDE/[Math]::Max($w,$h);\
foreach($n in @(LIST)){if($n -le $c){$p=[IO.Path]::Combine($dir,'p'+$n+'.png');$d.Slides.Item($n).Export($p,'PNG',[int]($w*$k),[int]($h*$k));Keep $p}};\
$d.Close()}finally{$a.AutomationSecurity=$safe;if(-not $shared){$a.Quit()}};";

#[allow(clippy::too_many_arguments)]
async fn microsoft(shell: &Path, name: &'static str, kind: Kind, file: &Path, sheet: Option<&str>, slides: &[usize], side: u32, dir: &Path) -> Result<Option<Drawn>, String> {
    let text = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    let (from, to) = (windows_path(file).ok_or("its path has no Windows form")?, windows_path(dir).ok_or("its path has no Windows form")?);
    let list = slides.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    let body = match kind {
        Kind::Words => WORD.to_string(),
        Kind::Sheets => EXCEL.replace("SHEET", &text(sheet.unwrap_or(""))),
        Kind::Slides => POWERPOINT.replace("SIDE", &side.to_string()).replace("LIST", &list),
    };
    let script = format!("{}{body}{TAIL}", HEAD.replace("'IN'", &format!("'{}'", text(&from))).replace("'OUT'", &format!("'{}'", text(&to))));
    let mut child = tokio::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .current_dir(if cfg!(windows) { dir } else { Path::new("/mnt/c") })
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| e.to_string())?;
    let (said, mut wrong) = (child.stdout.take().ok_or("no output")?, child.stderr.take().ok_or("no output")?);
    let mut lines = tokio::io::BufReader::new(said).lines();
    let (mut started, mut done) = (Vec::<u32>::new(), false);
    let mut errors = String::new();
    let work = async {
        while let Ok(Some(line)) = lines.next_line().await {
            match line.trim().split_once(' ') {
                Some(("pid", n)) => started.extend(n.parse::<u32>().ok()),
                None if line.trim() == "none" => return false,
                None if line.trim() == "done" => done = true,
                _ => {}
            }
        }
        let _ = wrong.read_to_string(&mut errors).await;
        true
    };
    match tokio::time::timeout(PATIENCE, work).await {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(_) => {
            // Most likely it asks something nobody sees. Only what was started
            // here is ended, and it is not asked a second time.
            let ids = started.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",");
            let end = format!("foreach($i in @({ids})){{$p=Get-CimInstance Win32_Process -Filter ('ProcessId='+$i);if($p -and ($p.Name -eq 'powershell.exe' -or $p.CommandLine -match 'Embedding|Automation')){{Stop-Process -Id $i -Force}}}}");
            let _ = tokio::time::timeout(Duration::from_secs(20), tokio::process::Command::new(shell).args(["-NoProfile", "-NonInteractive", "-Command", &end]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()).await;
            AWAY.lock().unwrap().push(name);
            return Err(format!("no answer within {} s", PATIENCE.as_secs()));
        }
    }
    let made = match kind {
        Kind::Slides => Drawn::Slides(slides.iter().filter_map(|n| Some((*n, std::fs::read(dir.join(format!("p{n}.png"))).ok()?))).collect()),
        _ => Drawn::Pdf(std::fs::read(dir.join("out.pdf")).unwrap_or_default()),
    };
    let empty = match &made {
        Drawn::Pdf(b) => b.is_empty(),
        Drawn::Slides(s) => s.is_empty(),
    };
    if !done || empty {
        let first = errors.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it gave no picture");
        return Err(first.chars().take(200).collect());
    }
    Ok(Some(made))
}

fn libre_office() -> Option<PathBuf> {
    if left_alone() {
        return None;
    }
    ["soffice", "libreoffice", "soffice.exe"].iter().find_map(|n| super::sandbox::which(n)).or_else(|| {
        ["/Applications/LibreOffice.app/Contents/MacOS/soffice", "C:/Program Files/LibreOffice/program/soffice.exe"].iter().map(PathBuf::from).find(|p| p.is_file())
    })
}

async fn libreoffice(program: &Path, kind: Kind, file: &Path, dir: &Path) -> Result<Vec<u8>, String> {
    let profile = url::Url::from_file_path(dir.join("profile")).map_err(|_| "no folder for it")?;
    // Hidden slides too: a page is the slide of the same number.
    let to = if kind == Kind::Slides { r#"pdf:impress_pdf_Export:{"ExportHiddenSlides":{"type":"boolean","value":"true"}}"# } else { "pdf" };
    let mut command = tokio::process::Command::new(program);
    command.arg(format!("-env:UserInstallation={profile}")).args(["--headless", "--norestore", "--convert-to", to, "--outdir"]).arg(dir).arg(file);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let group = child.id();
    match tokio::time::timeout(PATIENCE, child.wait_with_output()).await {
        Ok(out) => {
            let out = out.map_err(|e| e.to_string())?;
            std::fs::read(file.with_extension("pdf")).map_err(|_| {
                let said = String::from_utf8_lossy(&out.stderr);
                said.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("it made no PDF").chars().take(200).collect()
            })
        }
        Err(_) => {
            #[cfg(unix)]
            if let Some(group) = group {
                // SAFETY: a plain signal to the group started here.
                unsafe { libc::kill(-(group as libc::pid_t), libc::SIGKILL) };
            }
            AWAY.lock().unwrap().push("LibreOffice");
            Err(format!("no answer within {} s", PATIENCE.as_secs()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rels(target: &str, kind: &str) -> Option<String> {
        let xml = format!("<Relationships><Relationship Id=\"rId1\" Type=\"http://x/relationships/{kind}\" Target=\"{target}\" TargetMode=\"External\"/></Relationships>");
        let bytes = crate::tools::readers::tests::zip_of(&[("word/_rels/document.xml.rels", &xml)]);
        reaches_out(&Zip::parse(&bytes).unwrap())
    }

    // An office program fetches what a file refers to as it opens it.
    #[test]
    fn a_file_with_parts_elsewhere_is_not_given_to_a_program() {
        assert_eq!(rels("https://a.test/x.png", "image").as_deref(), Some("https://a.test/x.png"));
        assert!(rels("\\\\server\\share\\t.dotm", "attachedTemplate").is_some());
        assert!(rels("file://///server/share/t.dotm", "attachedTemplate").is_some());
        assert!(rels("file:///C:/Templates/t.dotm", "attachedTemplate").is_none());
        assert!(rels("https://a.test/", "hyperlink").is_none());
    }

    // The scripts go to PowerShell as one argument.
    #[test]
    fn the_scripts_hold_no_quote_that_would_end_the_argument() {
        for s in [HEAD, WORD, EXCEL, POWERPOINT, TAIL] {
            assert!(!s.contains('"') && !s.contains('\n'), "{s}");
        }
    }
}
