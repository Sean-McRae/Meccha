//! browser-use's default extensions, loaded the way browser-use 0.13.11
//! does it (`BrowserProfile._ensure_default_extensions_downloaded`): each is
//! downloaded once as a CRX from Google's update service into browser-use's
//! own cache (`$BROWSER_USE_CONFIG_DIR` or `$XDG_CONFIG_HOME/browseruse` or
//! `~/.config/browseruse`, then `/extensions/<id>/`, so other
//! installs share the cache), unpacked, skipped when its manifest is older than
//! V3, and the cookie extension is patched to pre-allow the whitelisted
//! domains. A failure only skips that extension.
//!
//! Note: branded Google Chrome 137+ ignores `--load-extension`; Chromium and
//! Chrome for Testing honour it. browser-use has the same limitation.

use std::path::{Path, PathBuf};

/// One default extension.
#[derive(Debug, Clone, Copy)]
pub struct DefaultExtension {
    pub name: &'static str,
    pub id: &'static str,
}

/// browser-use's list, in its order.
pub const DEFAULT_EXTENSIONS: &[DefaultExtension] = &[
    DefaultExtension {
        name: "uBlock Origin Lite",
        id: "ddkjiahejlhfcafbddmgiahcphecmpfh",
    },
    DefaultExtension {
        name: "I still don't care about cookies",
        id: "edibdbjcniadpccecjdfdjjppcpchdlm",
    },
    DefaultExtension {
        name: "Force Background Tab",
        id: "gidlfommnbibbmegmgajdbikelkdcmcl",
    },
];

/// browser-use's `cookie_whitelist_domains` default.
pub const COOKIE_WHITELIST_DOMAINS: &[&str] = &["nature.com", "qatarairways.com"];

/// Whether a console message or an exception (the event's parameters) comes
/// from a script of an extension Meccha loads itself: it runs in every page
/// and says nothing about the page.
pub fn from_ours(event: &serde_json::Value) -> bool {
    let details = event.get("exceptionDetails").unwrap_or(event);
    let frames = details.pointer("/stackTrace/callFrames").and_then(serde_json::Value::as_array);
    // Where it was raised; what called that says nothing.
    let raised = frames.into_iter().flatten().chain([details]).filter_map(|at| at.get("url")?.as_str()).find(|url| !url.is_empty());
    let id = raised.and_then(|url| url.strip_prefix("chrome-extension://")).and_then(|rest| rest.split('/').next());
    id.is_some_and(|id| DEFAULT_EXTENSIONS.iter().any(|ours| ours.id == id) || LOADED.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|ours| ours == id))
}

/// The ids Chrome gave the extensions Meccha loaded. One loaded from a folder
/// is not known by the id it has in the store.
static LOADED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The id Chrome gives an extension without a key of its own: the first half
/// of the SHA-256 of its path, in the letters a to p.
fn id_of_folder(dir: &Path) -> String {
    #[cfg(windows)]
    let path: Vec<u8> = std::os::windows::ffi::OsStrExt::encode_wide(dir.as_os_str()).flat_map(u16::to_le_bytes).collect();
    #[cfg(not(windows))]
    let path = dir.as_os_str().as_encoded_bytes().to_vec();
    let hash = ring::digest::digest(&ring::digest::SHA256, &path);
    hash.as_ref()[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|half| (b'a' + half) as char).collect()
}

/// The CRX download URL browser-use uses for `id`.
pub fn crx_url(id: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=133&acceptformat=crx3&x=id%3D{id}%26uc"
    )
}

/// `CONFIG.BROWSER_USE_EXTENSIONS_DIR`.
pub fn cache_dir() -> PathBuf {
    let config = match std::env::var_os("BROWSER_USE_CONFIG_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => {
            let xdg = match std::env::var_os("XDG_CONFIG_HOME") {
                Some(x) if !x.is_empty() => PathBuf::from(x),
                _ => crate::host::home_dir().join(".config"),
            };
            xdg.join("browseruse")
        }
    };
    config.join("extensions")
}

/// The Chrome flags browser-use adds when extensions are on.
pub fn extension_args(dirs: &[PathBuf]) -> Vec<String> {
    let mut args: Vec<String> = [
        "--enable-extensions",
        "--disable-extensions-file-access-check",
        "--disable-extensions-http-throttling",
        "--enable-extension-activity-logging",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if !dirs.is_empty() {
        let joined: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        args.push(format!("--load-extension={}", joined.join(",")));
        // Lets Meccha, and nobody else, have them run in places of their own.
        args.push("--enable-unsafe-extension-debugging".into());
    }
    args
}

/// Make sure every default extension is unpacked in `cache` (downloading
/// what is missing) and return the directories to load, in order.
pub async fn ensure_default_extensions(cache: &Path) -> Vec<PathBuf> {
    let _ = std::fs::create_dir_all(cache);
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .ok();
    let mut out = Vec::new();
    for ext in DEFAULT_EXTENSIONS {
        let dir = cache.join(ext.id);
        let crx = cache.join(format!("{}.crx", ext.id));
        let ready = if dir.join("manifest.json").exists() {
            true
        } else {
            let fetched = if crx.exists() {
                true
            } else {
                match &http {
                    Some(h) => download(h, &crx_url(ext.id), &crx).await,
                    None => false,
                }
            };
            fetched && {
                let crx = crx.clone();
                let dir2 = dir.clone();
                tokio::task::spawn_blocking(move || extract_crx(&crx, &dir2))
                    .await
                    .map(|r| r.map_err(|e| log::warn!("browser: extracting {}: {e}", ext.name)).is_ok())
                    .unwrap_or(false)
            }
        };
        if ready && manifest_v3(&dir, ext.name) {
            // Chrome goes by the path as given or by the real one.
            let ids = [Some(dir.clone()), dir.canonicalize().ok()].into_iter().flatten().map(|dir| id_of_folder(&dir));
            let mut loaded = LOADED.lock().unwrap_or_else(|p| p.into_inner());
            for id in ids {
                if !loaded.contains(&id) {
                    loaded.push(id);
                }
            }
            drop(loaded);
            out.push(dir);
        }
    }
    for dir in &out {
        if dir.ends_with("edibdbjcniadpccecjdfdjjppcpchdlm") {
            patch_cookie_extension(dir, COOKIE_WHITELIST_DOMAINS);
        }
    }
    if out.is_empty() {
        log::warn!("browser: no default extensions could be loaded");
    }
    out
}

async fn download(http: &reqwest::Client, url: &str, to: &Path) -> bool {
    let res = async {
        let bytes = http.get(url).send().await?.error_for_status()?.bytes().await?;
        Ok::<_, reqwest::Error>(bytes)
    }
    .await;
    match res {
        Ok(b) => std::fs::write(to, &b).is_ok(),
        Err(e) => {
            log::warn!("browser: downloading extension {url}: {e}");
            false
        }
    }
}

fn manifest_v3(dir: &Path, name: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("manifest.json")) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let mv = v.get("manifest_version").and_then(|m| m.as_i64()).unwrap_or(2);
    if mv < 3 {
        log::warn!("browser: skipping {name} extension: Manifest V{mv} is no longer supported by Chrome");
        return false;
    }
    true
}

/// The ZIP payload of a CRX (versions 2 and 3), or the bytes as-is when
/// they are already a plain ZIP.
pub fn crx_zip_payload(data: &[u8]) -> Result<&[u8], String> {
    if data.starts_with(b"PK") {
        return Ok(data);
    }
    if !data.starts_with(b"Cr24") {
        return Err("Invalid CRX file format".into());
    }
    let u32_at = |i: usize| -> Result<usize, String> {
        data.get(i..i + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
            .ok_or_else(|| "truncated CRX header".to_string())
    };
    let start = match u32_at(4)? {
        2 => 16 + u32_at(8)? + u32_at(12)?,
        3 => 12 + u32_at(8)?,
        v => return Err(format!("unsupported CRX version {v}")),
    };
    data.get(start..).ok_or_else(|| "truncated CRX".into())
}

/// browser-use's `_extract_extension`: replace `dir` with the CRX contents.
pub fn extract_crx(crx: &Path, dir: &Path) -> Result<(), String> {
    let data = std::fs::read(crx).map_err(|e| e.to_string())?;
    let zip = crx_zip_payload(&data)?;
    if dir.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
    super::cft::unzip(zip, dir).map_err(|e| e.to_string())?;
    if !dir.join("manifest.json").exists() {
        return Err("No manifest.json found in extension".into());
    }
    Ok(())
}

const COOKIE_OLD_INIT: &str = "async function initialize(checkInitialized, magic) {
  if (checkInitialized && initialized) {
    return;
  }
  loadCachedRules();
  await updateSettings();
  await recreateTabList(magic);
  initialized = true;
}";

/// browser-use's `_apply_minimal_extension_patch`: seed the cookie
/// extension's storage with whitelisted domains. Idempotent (once patched,
/// the original function text is gone).
pub fn patch_cookie_extension(dir: &Path, domains: &[&str]) -> bool {
    let bg = dir.join("data").join("background.js");
    let Ok(content) = std::fs::read_to_string(&bg) else {
        return false;
    };
    if !content.contains(COOKIE_OLD_INIT) {
        return false;
    }
    let entries: Vec<String> = domains.iter().map(|d| format!("        \"{d}\": true")).collect();
    let whitelist_js = format!("{{\n{}\n      }}", entries.join(",\n"));
    let new_init = format!(
        "// Pre-populate storage with configurable domain whitelist if empty
async function ensureWhitelistStorage() {{
  const result = await chrome.storage.local.get({{ settings: null }});
  if (!result.settings) {{
    const defaultSettings = {{
      statusIndicators: true,
      whitelistedDomains: {whitelist_js}
    }};
    await chrome.storage.local.set({{ settings: defaultSettings }});
  }}
}}

async function initialize(checkInitialized, magic) {{
  if (checkInitialized && initialized) {{
    return;
  }}
  loadCachedRules();
  await ensureWhitelistStorage(); // Add storage initialization
  await updateSettings();
  await recreateTabList(magic);
  initialized = true;
}}"
    );
    std::fs::write(&bg, content.replace(COOKIE_OLD_INIT, &new_init)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crx_headers() {
        let mut v3 = b"Cr24".to_vec();
        v3.extend_from_slice(&3u32.to_le_bytes());
        v3.extend_from_slice(&4u32.to_le_bytes());
        v3.extend_from_slice(b"HDR!PKzip");
        assert_eq!(crx_zip_payload(&v3).unwrap(), b"PKzip");
        let mut v2 = b"Cr24".to_vec();
        v2.extend_from_slice(&2u32.to_le_bytes());
        v2.extend_from_slice(&2u32.to_le_bytes());
        v2.extend_from_slice(&1u32.to_le_bytes());
        v2.extend_from_slice(b"kksPKz");
        assert_eq!(crx_zip_payload(&v2).unwrap(), b"PKz");
        assert!(crx_zip_payload(b"nope").is_err());
        assert_eq!(crx_zip_payload(b"PK\x03\x04").unwrap(), b"PK\x03\x04");
    }

    #[test]
    fn cookie_patch_matches_browser_use() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        let bg = dir.path().join("data/background.js");
        std::fs::write(&bg, format!("let x;\n{COOKIE_OLD_INIT}\nfoo();\n")).unwrap();
        assert!(patch_cookie_extension(dir.path(), COOKIE_WHITELIST_DOMAINS));
        let out = std::fs::read_to_string(&bg).unwrap();
        assert!(out.contains(
            "      whitelistedDomains: {\n        \"nature.com\": true,\n        \"qatarairways.com\": true\n      }\n"
        ));
        assert!(out.contains("await ensureWhitelistStorage(); // Add storage initialization"));
        assert!(!patch_cookie_extension(dir.path(), COOKIE_WHITELIST_DOMAINS));
    }

    #[test]
    fn a_folder_has_the_id_chrome_gives_it() {
        let dir = Path::new("/home/x/.config/browseruse/extensions/ddkjiahejlhfcafbddmgiahcphecmpfh");
        assert_eq!(id_of_folder(dir), "kbhkjpnnanlmjpojfejieogoinefpich");
        LOADED.lock().unwrap().push(id_of_folder(dir));
        assert!(from_ours(&serde_json::json!({"exceptionDetails": {"url": "chrome-extension://kbhkjpnnanlmjpojfejieogoinefpich/js/a.js"}})));
    }

    #[test]
    fn args_and_urls() {
        assert_eq!(extension_args(&[]).len(), 4);
        let a = extension_args(&[PathBuf::from("/a"), PathBuf::from("/b")]);
        assert!(a.iter().any(|arg| arg == "--load-extension=/a,/b"));
        assert!(crx_url("abc").ends_with("x=id%3Dabc%26uc"));
    }

    #[test]
    fn what_our_own_extensions_say_is_not_the_pages() {
        use serde_json::json;
        let ours = format!("chrome-extension://{}/js/scripting/isolated-api.js", DEFAULT_EXTENSIONS[0].id);
        let thrown = |urls: &[&str], url: &str| json!({"exceptionDetails": {"url": url, "stackTrace": {"callFrames": urls.iter().map(|u| json!({"url": u})).collect::<Vec<_>>()}}});
        assert!(from_ours(&thrown(&[&ours, "file:///game.html"], "")) && from_ours(&thrown(&[], &ours)));
        assert!(from_ours(&json!({"type": "error", "stackTrace": {"callFrames": [{"url": ours}]}})));
        // The page's own error, reached through a function the extension
        // wrapped; and an extension somebody is working on.
        assert!(!from_ours(&thrown(&["file:///game.html", &ours], "")));
        assert!(!from_ours(&thrown(&["chrome-extension://abcdefghijklmnop/a.js"], "")) && !from_ours(&thrown(&[], "")) && !from_ours(&json!({})));
    }
}
