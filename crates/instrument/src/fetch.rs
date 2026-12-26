use crate::card::{File, Problem};
use futures_util::StreamExt as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

/// Bytes here so far, and in all.
pub type Progress<'a> = &'a (dyn Fn(u64, u64) + Sync);

/// `489.2 MB`, `1.1 GB`.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1_000_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{:.1} GB", bytes as f64 / 1e9)
    }
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(ending);
    path.with_file_name(name)
}

/// A file gets its name only after its checksum matched; an archive leaves
/// a mark once it is unpacked, and is removed.
fn here(home: &Path, file: &File) -> bool {
    let path = home.join(&file.to);
    if file.unpack {
        return std::fs::read_to_string(beside(&path, ".unpacked")).is_ok_and(|s| s.trim() == file.sha256);
    }
    std::fs::metadata(path).is_ok_and(|m| m.len() == file.bytes)
}

pub fn missing<'a>(home: &Path, files: &[&'a File]) -> Vec<&'a File> {
    files.iter().filter(|f| !here(home, f)).copied().collect()
}

fn sum(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut sum = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(sum.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect()),
            n => sum.update(&buffer[..n]),
        }
    }
}

/// Bytes of a file that an earlier try brought.
pub fn begun(home: &Path, file: &File) -> u64 {
    std::fs::metadata(beside(&home.join(&file.to), ".part")).map_or(0, |m| m.len().min(file.bytes))
}

/// Fetch what is missing into `home`, going on where an earlier try stopped.
pub async fn fetch(client: &reqwest::Client, home: &Path, files: &[&File], progress: Progress<'_>) -> Result<(), Problem> {
    let want = missing(home, files);
    let total: u64 = want.iter().map(|f| f.bytes).sum();
    let mut before = 0;
    for file in want {
        let path = home.join(&file.to);
        let part = beside(&path, ".part");
        let disk = |e: std::io::Error| Problem(format!("could not write {}: {e}", path.display()));
        std::fs::create_dir_all(path.parent().unwrap_or(home)).map_err(disk)?;
        let mut have = std::fs::metadata(&part).map_or(0, |m| m.len());
        if have > file.bytes {
            std::fs::remove_file(&part).map_err(disk)?;
            have = 0;
        }
        if have < file.bytes {
            let stopped = |why: String| Problem(format!("the download of {} stopped ({why}); the next try goes on from there", file.to));
            let mut request = client.get(&file.url);
            if have > 0 {
                request = request.header("Range", format!("bytes={have}-"));
            }
            let reply = request.send().await.map_err(|e| stopped(e.to_string()))?;
            if !reply.status().is_success() {
                return Err(stopped(format!("the server answered {}", reply.status())));
            }
            // A server that ignores the range sends all of it again.
            let on = have > 0 && reply.status().as_u16() == 206;
            if !on {
                have = 0;
            }
            let mut to = std::fs::OpenOptions::new().create(true).write(true).append(on).truncate(!on).open(&part).map_err(disk)?;
            let mut body = reply.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|e| stopped(e.to_string()))?;
                have += chunk.len() as u64;
                if have > file.bytes {
                    return Err(stopped("more arrived than the card says".into()));
                }
                to.write_all(&chunk).map_err(disk)?;
                progress(before + have, total);
            }
        }
        if have != file.bytes || !sum(&part).map_err(disk)?.eq_ignore_ascii_case(&file.sha256) {
            if have == file.bytes {
                let _ = std::fs::remove_file(&part);
                return Err(Problem(format!("{} is not the file the card names (its checksum differs) and was removed", file.to)));
            }
            return Err(Problem(format!("{} arrived incomplete; the next try goes on from there", file.to)));
        }
        std::fs::rename(&part, &path).map_err(disk)?;
        if file.unpack {
            unpack(&path)?;
            std::fs::write(beside(&path, ".unpacked"), &file.sha256).map_err(disk)?;
            let _ = std::fs::remove_file(&path);
        }
        before += file.bytes;
    }
    Ok(())
}

/// Unpack an archive into the folder it is in, with the system's own
/// programs, which refuse names that lead outside.
fn unpack(path: &Path) -> Result<(), Problem> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let zip = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let mut command = if cfg!(windows) {
        // Windows' own reads both; another `tar` on the path takes `C:` for
        // the name of a machine.
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let mut c = std::process::Command::new(Path::new(&system).join("System32").join("tar.exe"));
        c.arg("-xf").arg(path).arg("-C").arg(dir);
        c
    } else if zip {
        let mut c = std::process::Command::new("unzip");
        c.arg("-qo").arg(path).arg("-d").arg(dir);
        c
    } else {
        let mut c = std::process::Command::new("tar");
        c.arg("-xf").arg(path).arg("-C").arg(dir);
        c
    };
    let done = command.stdin(std::process::Stdio::null()).output().map_err(|e| Problem(format!("could not start {} to unpack {}: {e}", if zip { "unzip" } else { "tar" }, path.display())))?;
    if done.status.success() { Ok(()) } else { Err(Problem(format!("could not unpack {}: {}", path.display(), String::from_utf8_lossy(&done.stderr).trim()))) }
}
