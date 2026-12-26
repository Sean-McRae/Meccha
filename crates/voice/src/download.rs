//! The models voice needs, and fetching them: only after the person agreed,
//! from pinned addresses, resumable, and trusted only once their checksums
//! match.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::error::{ErrorKind, VoiceError};
use super::{env, DownloadEvent, ModelOffer};

pub struct ModelFile {
    pub name: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

pub struct Package {
    /// The folder's name; changes with the files, so versions never mix.
    pub id: &'static str,
    pub name: &'static str,
    pub credit: &'static str,
    pub files: &'static [ModelFile],
}

pub const ENCODER: &str = "encoder_model_q4.onnx";
pub const DECODER: &str = "decoder_model_merged_q4.onnx";
pub const DETECTOR: &str = "silero_vad_16k_op15.onnx";

macro_rules! cohere {
    ($file:literal) => {
        concat!("https://huggingface.co/onnx-community/cohere-transcribe-2.0-nano-ONNX/resolve/772ddbc4c50b683b944afd58dc48e1bbc9040797/onnx/", $file)
    };
}

/// The same model's vocabulary, as plain text.
macro_rules! words {
    ($file:literal) => {
        concat!("https://huggingface.co/istupakov/cohere-transcribe-2.0-nano-onnx/resolve/f9ea5867af8688f80787dc1eac46125de7d4d30b/", $file)
    };
}

const SILERO: ModelFile = ModelFile {
    name: DETECTOR,
    url: "https://huggingface.co/istupakov/silero-vad-onnx/resolve/4eb445749f1adca3812a6a971e870c7d344d733d/silero_vad_16k_op15.onnx",
    bytes: 1_250_932,
    sha256: "59892301a48e373121ff29ef512598b4e5ff7ebba1a461e05d490fb3c21b354b",
};

/// Enough when a server transcribes: tells speech from silence.
pub const HEARING: Package =
    Package { id: "silero-vad-6", name: "Silero VAD", credit: "Silero Team · MIT", files: &[SILERO] };

/// Transcribes on this machine.
pub const SPEECH: Package = Package {
    id: "cohere-transcribe-2-nano-q4",
    name: "Cohere Transcribe 2 Nano",
    credit: "Cohere Labs · Apache 2.0, with Silero VAD · MIT",
    files: &[
        ModelFile {
            name: "config.json",
            url: words!("config.json"),
            bytes: 503,
            sha256: "eb91ef4310ed2d7d7e3ec712c4c36c8cd5ac4abe832db1d67e0c8b2f3529402e",
        },
        ModelFile {
            name: "vocab.txt",
            url: words!("vocab.txt"),
            bytes: 207_432,
            sha256: "21ab6cd6f8e45f78021764f2e904e66434ff3a82508463a7f0a218eada320899",
        },
        ModelFile {
            name: "alignment.json",
            url: words!("alignment.json"),
            bytes: 527_544,
            sha256: "af2ca2afb9121c20ec68ab6c82aab44f810937f1923c6a45be3977443e9c12b2",
        },
        SILERO,
        ModelFile {
            name: DECODER,
            url: cohere!("decoder_model_merged_q4.onnx"),
            bytes: 231_730,
            sha256: "4cfefda868de8c21a6dc61f1b02866fa9a6a2a6adc665f3fa2ed7d7d4aae2a87",
        },
        ModelFile {
            name: "decoder_model_merged_q4.onnx_data",
            url: cohere!("decoder_model_merged_q4.onnx_data"),
            bytes: 119_590_912,
            sha256: "f16753ba8f7be5743b85430768d2f956aee6cf88bd16ca858e2234488a385a67",
        },
        ModelFile {
            name: ENCODER,
            url: cohere!("encoder_model_q4.onnx"),
            bytes: 963_817,
            sha256: "785079b9d128be0c60875457f9d532d54a3877f9872a508618951c5806341030",
        },
        ModelFile {
            name: "encoder_model_q4.onnx_data",
            url: cohere!("encoder_model_q4.onnx_data"),
            bytes: 423_022_036,
            sha256: "455bd3e0856f847048a851f46bdbd1ae1b4e270ba2b1f0e9268bfc94a5e4cfaa",
        },
    ],
};

/// `489.2 MB`, `1.1 GB`.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1_000_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{:.1} GB", bytes as f64 / 1e9)
    }
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

fn part(folder: &Path, file: &ModelFile) -> PathBuf {
    folder.join(format!("{}.part", file.name))
}

/// A file gets its name only after its checksum matched, so the right size
/// is enough to tell that it is there.
fn present(folder: &Path, file: &ModelFile) -> bool {
    size(&folder.join(file.name)) == file.bytes
}

impl Package {
    pub fn folder(&self, models: &Path) -> PathBuf {
        models.join(self.id)
    }

    pub fn installed(&self, models: &Path) -> bool {
        self.files.iter().all(|f| present(&self.folder(models), f))
    }

    fn done(&self, folder: &Path) -> u64 {
        let done = |f: &ModelFile| if present(folder, f) { f.bytes } else { size(&part(folder, f)).min(f.bytes) };
        self.files.iter().map(done).sum()
    }

    pub fn offer(&self, models: &Path) -> ModelOffer {
        let folder = self.folder(models);
        ModelOffer {
            name: self.name.into(),
            credit: self.credit.into(),
            bytes: self.files.iter().map(|f| f.bytes).sum(),
            done: self.done(&folder),
            host: host(self.files[0].url).into(),
            folder,
        }
    }

    /// Fetches what is missing. `progress` returns false to stop.
    pub fn fetch(&self, models: &Path, progress: &mut dyn FnMut(DownloadEvent) -> bool) {
        let end = match self.try_fetch(models, progress) {
            Ok(true) => DownloadEvent::Done,
            Ok(false) => return,
            Err(error) => DownloadEvent::Failed(error),
        };
        progress(end);
    }

    fn try_fetch(&self, models: &Path, progress: &mut dyn FnMut(DownloadEvent) -> bool) -> Result<bool, VoiceError> {
        let folder = self.folder(models);
        std::fs::create_dir_all(&folder).map_err(|e| disk(&folder, &e))?;
        // Two sessions must not write the same file.
        let _lock = lock(&folder)?;
        let total = self.files.iter().map(|f| f.bytes).sum::<u64>();
        let missing = total - self.done(&folder);
        if let Some(free) = free_space(&folder).filter(|free| *free < missing + (64 << 20)) {
            let need = size_text(missing);
            return Err(VoiceError::new(
                ErrorKind::NoRoom,
                format!("The speech model needs {need}, and {} is free", size_text(free)),
                format!("Free some space on the disk of {}, then try again", folder.display()),
            ));
        }
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| disk(&folder, &e))?;
        let client = client()?;
        for file in self.files.iter().filter(|f| !present(&folder, f)) {
            let before = self.done(&folder) - size(&part(&folder, file)).min(file.bytes);
            let mut report = |bytes: u64| progress(DownloadEvent::Progress { done: before + bytes, total });
            if !runtime.block_on(get(&client, file, &part(&folder, file), &mut report))? {
                return Ok(false);
            }
            if !progress(DownloadEvent::Checking) {
                return Ok(false);
            }
            keep(&folder, file)?;
        }
        Ok(true)
    }
}

/// Gives a complete file its name if its checksum matches; else removes it.
fn keep(folder: &Path, file: &ModelFile) -> Result<(), VoiceError> {
    let path = part(folder, file);
    let sum = sha256(&path).map_err(|e| disk(&path, &e))?;
    if sum != file.sha256 {
        let _ = std::fs::remove_file(&path);
        return Err(VoiceError::new(
            ErrorKind::ModelDamaged,
            format!("{} arrived damaged or was changed on the way, and was removed", file.name),
            "Download it again; if this repeats, check the network for something that rewrites downloads",
        ));
    }
    std::fs::rename(&path, folder.join(file.name)).map_err(|e| disk(&path, &e))
}

fn sha256(path: &Path) -> std::io::Result<String> {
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

fn host(url: &str) -> &str {
    url.split("://").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or(url)
}

fn disk(path: &Path, err: &std::io::Error) -> VoiceError {
    let full = err.raw_os_error() == Some(libc::ENOSPC);
    let kind = if full { ErrorKind::NoRoom } else { ErrorKind::Download };
    VoiceError::new(kind, format!("Could not write {} ({err})", path.display()), "Check the free space and the folder's permissions, then try again")
}

fn network(file: &ModelFile, why: &str) -> VoiceError {
    VoiceError::new(
        ErrorKind::Download,
        format!("The download from {} stopped ({why})", host(file.url)),
        "Check the connection and download again; it goes on from here",
    )
}

/// Only the person's own proxy settings count, never a project's.
pub fn client_builder() -> reqwest::ClientBuilder {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .user_agent(concat!("meccha/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .tcp_keepalive(Duration::from_secs(60))
        .tcp_keepalive_interval(Duration::from_secs(30))
        .tcp_keepalive_retries(4);
    // Else a busy service that has not read a large request for 30 s is
    // given up on (as `lasting` in Meccha's provider/reach.rs).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        builder = builder.tcp_user_timeout(None);
    }
    let excluded = ["NO_PROXY", "no_proxy"].iter().find_map(|n| env::var(n)).and_then(|list| reqwest::NoProxy::from_string(&list));
    type Make = fn(String) -> reqwest::Result<reqwest::Proxy>;
    let kinds: [(&[&str], Make); 2] = [
        (&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"], |url| reqwest::Proxy::https(url)),
        (&["http_proxy", "ALL_PROXY", "all_proxy"], |url| reqwest::Proxy::http(url)),
    ];
    for (names, make) in kinds {
        if let Some(proxy) = names.iter().find_map(|n| env::var(n)).and_then(|url| make(url).ok()) {
            builder = builder.proxy(proxy.no_proxy(excluded.clone()));
        }
    }
    builder
}

/// For fetching large files, under the person's own proxy settings.
pub fn client() -> Result<reqwest::Client, VoiceError> {
    client_builder()
        .https_only(!cfg!(test))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| VoiceError::new(ErrorKind::Download, format!("Could not start the download ({e})"), "Check the proxy settings, then try again"))
}

/// Appends to `path` until the file is whole. Goes on after interruptions,
/// from what is already there; gives up after several without progress.
async fn get(client: &reqwest::Client, file: &ModelFile, path: &Path, report: &mut dyn FnMut(u64) -> bool) -> Result<bool, VoiceError> {
    const TRIES: u32 = 5;
    let mut failures = 0;
    let mut why = String::new();
    while failures < TRIES {
        if failures > 0 {
            tokio::time::sleep(Duration::from_millis(500 << failures)).await;
        }
        let mut done = size(path);
        if done > file.bytes {
            std::fs::remove_file(path).map_err(|e| disk(path, &e))?;
            done = 0;
        }
        if !report(done) {
            return Ok(false);
        }
        if done == file.bytes {
            return Ok(true);
        }
        failures += 1;
        let mut response = match client.get(file.url).header("Range", format!("bytes={done}-")).send().await {
            Ok(response) => response,
            Err(err) => {
                why = if err.is_connect() { "no connection".into() } else { err.without_url().to_string() };
                continue;
            }
        };
        let status = response.status();
        if !status.is_success() {
            why = format!("HTTP {}", status.as_u16());
            if status.is_client_error() && status.as_u16() != 429 && status.as_u16() != 408 {
                break;
            }
            continue;
        }
        // A server that ignores the range sends the file from its start.
        let whole = status.as_u16() == 200;
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(!whole)
            .truncate(whole)
            .open(path)
            .map_err(|e| disk(path, &e))?;
        if whole {
            done = 0;
        }
        loop {
            match response.chunk().await {
                Ok(Some(bytes)) => {
                    if done + bytes.len() as u64 > file.bytes {
                        let _ = std::fs::remove_file(path);
                        return Err(network(file, "it sent more than the file"));
                    }
                    out.write_all(&bytes).map_err(|e| disk(path, &e))?;
                    done += bytes.len() as u64;
                    failures = 0;
                    if !report(done) {
                        return Ok(false);
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    why = err.without_url().to_string();
                    break;
                }
            }
        }
        out.sync_all().map_err(|e| disk(path, &e))?;
    }
    if size(path) == file.bytes {
        return Ok(true);
    }
    Err(network(file, &why))
}

fn lock(folder: &Path) -> Result<std::fs::File, VoiceError> {
    use std::os::fd::AsRawFd as _;
    let file = std::fs::File::create(folder.join(".lock")).map_err(|e| disk(folder, &e))?;
    // SAFETY: flock on a descriptor we own; released when the file is dropped.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(VoiceError::new(ErrorKind::Download, "Another Meccha session is downloading the speech model", "Wait for it to finish"));
    }
    Ok(file)
}

fn free_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: a valid C string, and a struct the call fills in.
    unsafe {
        let mut info: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut info) == 0).then(|| info.f_bavail as u64 * info.f_frsize as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    const BODY: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    const SUM: &str = "74e7e5bb9d22d6db26bf76946d40fff3ea9f0346b884fd0694920fccfad15e33";

    /// Serves `BODY` and cuts each connection after `cut` bytes of it.
    /// Records the ranges asked for.
    fn serve(cut: usize, ranges: bool, body: &'static [u8]) -> (String, Arc<Mutex<Vec<usize>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let request = read_head(&mut socket);
                let start = request.split("bytes=").nth(1).and_then(|r| r.split('-').next()?.parse().ok()).unwrap_or(0);
                seen.lock().unwrap().push(start);
                let (from, status) = if ranges { (start, "206 Partial Content") } else { (0, "200 OK") };
                let rest = &body[from..];
                let _ = write!(socket, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n", rest.len());
                let _ = socket.write_all(&rest[..rest.len().min(cut)]);
            }
        });
        (url, asked)
    }

    fn read_head(socket: &mut TcpStream) -> String {
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).unwrap_or(0) == 1 {
            head.push(byte[0]);
        }
        String::from_utf8_lossy(&head).to_ascii_lowercase()
    }

    fn package(url: String) -> Package {
        let file = ModelFile { name: "model", url: Box::leak(url.into_boxed_str()), bytes: BODY.len() as u64, sha256: SUM };
        Package { id: "test", name: "Test", credit: "", files: Box::leak(Box::new([file])) }
    }

    fn fetch(package: &Package, models: &Path) -> Vec<DownloadEvent> {
        let mut events = Vec::new();
        package.fetch(models, &mut |e| {
            events.push(e);
            true
        });
        events
    }

    #[test]
    fn a_broken_connection_goes_on_where_it_stopped() {
        let home = tempfile::tempdir().unwrap();
        let (url, asked) = serve(20, true, BODY);
        let package = package(url);
        assert!(!package.installed(home.path()));
        let events = fetch(&package, home.path());
        assert_eq!(events.last(), Some(&DownloadEvent::Done), "{events:?}");
        assert!(package.installed(home.path()));
        assert_eq!(*asked.lock().unwrap(), [0, 20]);
        assert_eq!(std::fs::read(home.path().join("test/model")).unwrap(), BODY);
    }

    #[test]
    fn stopping_keeps_the_bytes_and_the_offer_counts_them() {
        let home = tempfile::tempdir().unwrap();
        let (url, asked) = serve(20, true, BODY);
        let package = package(url);
        package.fetch(home.path(), &mut |e| !matches!(e, DownloadEvent::Progress { done: 20, .. }));
        assert_eq!(package.offer(home.path()).done, 20);
        assert!(!package.installed(home.path()));
        assert_eq!(fetch(&package, home.path()).last(), Some(&DownloadEvent::Done));
        assert_eq!(asked.lock().unwrap()[..2], [0, 20]);
    }

    #[test]
    fn a_server_without_ranges_starts_over_and_still_ends_right() {
        let home = tempfile::tempdir().unwrap();
        let (url, _) = serve(usize::MAX, false, BODY);
        let package = package(url);
        std::fs::create_dir_all(home.path().join("test")).unwrap();
        std::fs::write(home.path().join("test/model.part"), b"012345").unwrap();
        assert_eq!(fetch(&package, home.path()).last(), Some(&DownloadEvent::Done));
    }

    #[test]
    fn changed_bytes_are_refused_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let (url, _) = serve(usize::MAX, true, b"0123456789abcdefghijklmnopqrstuvwxyX");
        let package = package(url);
        let events = fetch(&package, home.path());
        assert!(matches!(events.last(), Some(DownloadEvent::Failed(e)) if e.kind == ErrorKind::ModelDamaged), "{events:?}");
        assert_eq!(package.offer(home.path()).done, 0);
        assert!(!package.installed(home.path()));
    }

    #[test]
    fn the_shipped_package_is_pinned() {
        for file in SPEECH.files {
            assert!(file.url.starts_with("https://huggingface.co/") && file.url.ends_with(file.name));
            let revision = file.url.split("/resolve/").nth(1).unwrap().split('/').next().unwrap();
            assert_eq!((revision.len(), file.sha256.len()), (40, 64));
        }
    }
}
