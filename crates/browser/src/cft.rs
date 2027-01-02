//! Chrome for Testing: the fallback when no Chrome is installed.
//! [`download_chrome_for_testing`] fetches the current Stable build named
//! by Google's `last-known-good-versions-with-downloads.json` and unpacks it
//! under `<Meccha config dir>/browser/chrome-for-testing/<version>/`, where
//! [`super::launch::find_chrome`] looks last. Nothing downloads on its own:
//! a caller (the tool layer, after asking) decides to run it.

use super::error::{BrowserError, Result};
use futures_util::StreamExt;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

const VERSIONS_URL: &str =
    "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";

/// `<config dir>/browser/chrome-for-testing`.
pub fn install_root() -> PathBuf {
    crate::host::config_dir()
        .join("browser")
        .join("chrome-for-testing")
}

/// Chrome for Testing's platform name for this machine.
pub fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux64"),
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("windows", "x86_64") => Some("win64"),
        ("windows", "x86") => Some("win32"),
        _ => None,
    }
}

/// The executable inside an unpacked archive for `platform`.
pub fn binary_in(dir: &Path, platform: &str) -> PathBuf {
    let top = dir.join(format!("chrome-{platform}"));
    if platform.starts_with("mac") {
        top.join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
    } else if platform.starts_with("win") {
        top.join("chrome.exe")
    } else {
        top.join("chrome")
    }
}

/// Builds already downloaded, newest version first.
pub fn installed_chromes() -> Vec<PathBuf> {
    let Some(plat) = platform() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(install_root()) else {
        return Vec::new();
    };
    let mut versions: Vec<(Vec<u64>, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let key: Option<Vec<u64>> = name.split('.').map(|p| p.parse().ok()).collect();
            Some((key?, e.path()))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions
        .into_iter()
        .map(|(_, d)| binary_in(&d, plat))
        .collect()
}

/// Download and unpack the Stable Chrome for Testing; returns the binary.
/// Reuses an existing install of the same version.
pub async fn download_chrome_for_testing() -> Result<PathBuf> {
    let plat = platform().ok_or_else(|| {
        BrowserError::ChromeNotFound(format!(
            "Chrome for Testing has no build for {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    })?;
    let http = reqwest::Client::builder()
        .user_agent(concat!("meccha/", env!("CARGO_PKG_VERSION")))
        // A large download outlasts a line that is away for a minute.
        .tcp_keepalive(None)
        .build()
        .map_err(|e| BrowserError::Io(e.to_string()))?;
    let index: Value = http
        .get(VERSIONS_URL)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| BrowserError::Io(format!("fetching the Chrome for Testing index: {e}")))?
        .json()
        .await
        .map_err(|e| BrowserError::Io(format!("reading the Chrome for Testing index: {e}")))?;
    let (version, url) = stable_download(&index, plat).ok_or_else(|| {
        BrowserError::Io(format!("the Chrome for Testing index lists no Stable build for {plat}"))
    })?;
    let dest = install_root().join(&version);
    let binary = binary_in(&dest, plat);
    if binary.is_file() {
        return Ok(binary);
    }
    std::fs::create_dir_all(install_root())?;
    let staging = install_root().join(format!(".{version}.{}.partial", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let zip_path = staging.join("chrome.zip");
    {
        let resp = http
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| BrowserError::Io(format!("downloading {url}: {e}")))?;
        let mut file = std::fs::File::create(&zip_path)?;
        let mut body = resp.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| BrowserError::Io(format!("downloading {url}: {e}")))?;
            file.write_all(&chunk)?;
        }
    }
    let unpack_dir = staging.join("out");
    let zip_for_task = zip_path.clone();
    let out_for_task = unpack_dir.clone();
    tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&zip_for_task)?;
        unzip(&bytes, &out_for_task)
    })
    .await
    .map_err(|e| BrowserError::Io(e.to_string()))??;
    // Another Meccha may have been sooner, and its browser runs already.
    if binary.is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Ok(binary);
    }
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&unpack_dir, &dest)?;
    let _ = std::fs::remove_dir_all(&staging);
    if !binary.is_file() {
        return Err(BrowserError::Io(format!(
            "the Chrome for Testing archive did not contain {}",
            binary.display()
        )));
    }
    Ok(binary)
}

/// `(version, url)` of the Stable `chrome` download for `platform`.
pub fn stable_download(index: &Value, platform: &str) -> Option<(String, String)> {
    let stable = index.get("channels")?.get("Stable")?;
    let version = stable.get("version")?.as_str()?.to_string();
    let url = stable
        .get("downloads")?
        .get("chrome")?
        .as_array()?
        .iter()
        .find(|d| d.get("platform").and_then(Value::as_str) == Some(platform))?
        .get("url")?
        .as_str()?
        .to_string();
    Some((version, url))
}

// ---------------------------------------------------------------------------
// A small zip reader (stored and deflate entries, Unix modes and symlinks),
// enough for Chrome for Testing archives without another dependency.

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn bad(msg: impl Into<String>) -> BrowserError {
    BrowserError::Io(format!("bad zip archive: {}", msg.into()))
}

/// Extract `zip` into `out`. Rejects entries that would escape `out`.
pub(crate) fn unzip(zip: &[u8], out: &Path) -> Result<()> {
    // End of central directory: scan back for its signature.
    let eocd = (0..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| u32le(zip, i) == Some(0x0605_4b50))
        .ok_or_else(|| bad("no end of central directory"))?;
    let entries = u16le(zip, eocd + 10).ok_or_else(|| bad("truncated"))? as usize;
    let cd_offset = u32le(zip, eocd + 16).ok_or_else(|| bad("truncated"))? as usize;
    if entries == 0xFFFF || cd_offset == 0xFFFF_FFFF {
        return Err(bad("zip64 archives are not supported"));
    }
    std::fs::create_dir_all(out)?;
    let mut p = cd_offset;
    for _ in 0..entries {
        if u32le(zip, p) != Some(0x0201_4b50) {
            return Err(bad("corrupt central directory"));
        }
        let field = |o: usize| u16le(zip, p + o).ok_or_else(|| bad("truncated"));
        let method = field(10)?;
        let crc = u32le(zip, p + 16).ok_or_else(|| bad("truncated"))?;
        let csize = u32le(zip, p + 20).ok_or_else(|| bad("truncated"))? as usize;
        let usize_ = u32le(zip, p + 24).ok_or_else(|| bad("truncated"))? as usize;
        let name_len = field(28)? as usize;
        let extra_len = field(30)? as usize;
        let comment_len = field(32)? as usize;
        let external = u32le(zip, p + 38).ok_or_else(|| bad("truncated"))?;
        let local = u32le(zip, p + 42).ok_or_else(|| bad("truncated"))? as usize;
        let name = zip
            .get(p + 46..p + 46 + name_len)
            .ok_or_else(|| bad("truncated name"))?;
        let name = String::from_utf8_lossy(name).replace('\\', "/");
        p += 46 + name_len + extra_len + comment_len;

        let rel = Path::new(&name);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(bad(format!("entry {name} escapes the destination")));
        }
        let target = out.join(rel);
        if name.ends_with('/') {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if u32le(zip, local) != Some(0x0403_4b50) {
            return Err(bad(format!("missing local header for {name}")));
        }
        let lname = u16le(zip, local + 26).ok_or_else(|| bad("truncated"))? as usize;
        let lextra = u16le(zip, local + 28).ok_or_else(|| bad("truncated"))? as usize;
        let start = local + 30 + lname + lextra;
        let raw = zip
            .get(start..start + csize)
            .ok_or_else(|| bad(format!("truncated data for {name}")))?;
        let data = match method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, usize_.max(1))
                .map_err(|e| bad(format!("inflating {name}: {e:?}")))?,
            m => return Err(bad(format!("{name} uses unsupported method {m}"))),
        };
        if data.len() != usize_ || crc32(&data) != crc {
            return Err(bad(format!("checksum mismatch in {name}")));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mode = external >> 16;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if mode & 0o170000 == 0o120000 {
                let link = String::from_utf8_lossy(&data).to_string();
                let _ = std::fs::remove_file(&target);
                std::os::unix::fs::symlink(link, &target)?;
                continue;
            }
            std::fs::write(&target, &data)?;
            if mode & 0o777 != 0 {
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o777))?;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            std::fs::write(&target, &data)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A zip writer for the test: stored or deflated entries with modes.
    fn make_zip(entries: &[(&str, &[u8], u32, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, mode, deflate) in entries {
            let (method, body) = if *deflate {
                (8u16, miniz_oxide::deflate::compress_to_vec(data, 6))
            } else {
                (0u16, data.to_vec())
            };
            let offset = out.len() as u32;
            let crc = crc32(data);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&body);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[20, 3, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&(mode << 16).to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let n = entries.len() as u16;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out
    }

    #[test]
    fn unzip_round_trip_with_modes_and_symlinks() {
        let big = b"chrome ".repeat(5000);
        let zip = make_zip(&[
            ("chrome-linux64/", b"", 0o040755, false),
            ("chrome-linux64/chrome", &big, 0o100755, true),
            ("chrome-linux64/readme.txt", b"hello", 0o100644, false),
            ("chrome-linux64/link", b"chrome", 0o120777, false),
        ]);
        let dir = tempfile::tempdir().unwrap();
        unzip(&zip, dir.path()).unwrap();
        let bin = dir.path().join("chrome-linux64/chrome");
        assert_eq!(std::fs::read(&bin).unwrap(), big);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("chrome-linux64/readme.txt")).unwrap(),
            "hello"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&bin).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
            let link = std::fs::read_link(dir.path().join("chrome-linux64/link")).unwrap();
            assert_eq!(link, Path::new("chrome"));
        }
    }

    #[test]
    fn unzip_rejects_escapes_and_corruption() {
        let zip = make_zip(&[("../evil", b"x", 0o100644, false)]);
        let dir = tempfile::tempdir().unwrap();
        assert!(unzip(&zip, dir.path()).is_err());
        let mut zip = make_zip(&[("ok", b"abc", 0o100644, false)]);
        // Flip a data byte: the checksum must catch it.
        let pos = zip.windows(3).position(|w| w == b"abc").unwrap();
        zip[pos] = b'x';
        assert!(unzip(&zip, dir.path()).is_err());
        assert!(unzip(b"not a zip at all", dir.path()).is_err());
    }

    #[test]
    fn stable_download_picks_platform() {
        let index = json!({"channels": {"Stable": {"version": "1.2.3.4", "downloads": {"chrome": [
            {"platform": "win64", "url": "https://x/win.zip"},
            {"platform": "linux64", "url": "https://x/linux.zip"}]}}}});
        assert_eq!(
            stable_download(&index, "linux64"),
            Some(("1.2.3.4".into(), "https://x/linux.zip".into()))
        );
        assert_eq!(stable_download(&index, "mac-arm64"), None);
        assert!(binary_in(Path::new("/r"), "linux64").ends_with("chrome-linux64/chrome"));
    }

    #[test]
    fn crc_matches_reference() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
