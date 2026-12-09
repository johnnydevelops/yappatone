//! Downloading the speech recognizer (libvosk) and a model on request.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};

/// A small (~40 MB) English model, good enough for commands.
pub const MODEL_SMALL_EN_URL: &str = "https://alphacephei.com/vosk/models/vosk-model-small-en-us-0.15.zip";
/// Where to browse other languages' models.
pub const MODELS_PAGE: &str = "https://alphacephei.com/vosk/models";

/// The libvosk release archive for this platform, if one is published.
pub fn library_url() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("https://github.com/alphacep/vosk-api/releases/download/v0.3.45/vosk-linux-x86_64-0.3.45.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("https://github.com/alphacep/vosk-api/releases/download/v0.3.45/vosk-linux-aarch64-0.3.45.zip")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("https://github.com/alphacep/vosk-api/releases/download/v0.3.45/vosk-win64-0.3.45.zip")
    } else if cfg!(target_os = "macos") {
        // The last release with a macOS build (universal library).
        Some("https://github.com/alphacep/vosk-api/releases/download/v0.3.42/vosk-osx-0.3.42.zip")
    } else {
        None
    }
}

// `ring` is deprecated in rustls only because it lacks post-quantum key exchange; that's fine
// for downloading public files, and it avoids needing a C toolchain.
#[allow(deprecated)]
fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent(concat!("Yappatone/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(20)))
        .build()
        .into()
}

/// Download a zip and extract it into `dest`, flattening a single top-level folder
/// (so `vosk-model-small-en-us-0.15/am/…` lands in `dest/am/…`).
///
/// `progress(done, total)` is called as bytes arrive; setting `cancel` stops the download.
pub fn download_and_unzip(url: &str, dest: &Path, mut progress: impl FnMut(u64, Option<u64>), cancel: &AtomicBool) -> anyhow::Result<()> {
    let resp = agent().get(url).call().with_context(|| format!("downloading {url}"))?;
    let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    let mut reader = resp.into_body().into_reader();
    let mut data = Vec::with_capacity(total.unwrap_or(1 << 20) as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("download cancelled");
        }
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        progress(data.len() as u64, total);
    }
    unzip(&data, dest)
}

/// Extract a zip archive held in memory into `dest`, flattening a single top-level folder.
pub fn unzip(data: &[u8], dest: &Path) -> anyhow::Result<()> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).context("the download isn't a zip archive")?;
    let names: Vec<PathBuf> = (0..zip.len()).filter_map(|i| zip.by_index(i).ok()?.enclosed_name()).collect();
    let prefix = common_root(&names);
    fs::create_dir_all(dest)?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        // enclosed_name rejects absolute paths and `..`, so nothing escapes `dest`.
        let Some(name) = file.enclosed_name() else { continue };
        let rel = match &prefix {
            Some(p) => match name.strip_prefix(p) {
                Ok(r) => r.to_path_buf(),
                Err(_) => name,
            },
            None => name,
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        if file.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::with_capacity(file.size() as usize);
        file.read_to_end(&mut buf)?;
        fs::File::create(&out)?.write_all(&buf)?;
    }
    Ok(())
}

/// The single folder every entry lives in, if there is one.
fn common_root(names: &[PathBuf]) -> Option<PathBuf> {
    let first = names.first()?.components().next()?;
    let root = PathBuf::from(first.as_os_str());
    let all_inside = names.iter().all(|n| n.starts_with(&root) && (n.components().count() > 1 || n == &root));
    let any_deeper = names.iter().any(|n| n.components().count() > 1);
    (all_inside && any_deeper).then_some(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            for (name, data) in entries {
                w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(data).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn unzip_flattens_single_root() {
        let dir = tempfile::tempdir().unwrap();
        let z = make_zip(&[("model-x/am/final.mdl", b"a"), ("model-x/conf/model.conf", b"b")]);
        unzip(&z, dir.path()).unwrap();
        assert!(dir.path().join("am/final.mdl").is_file());
        assert!(dir.path().join("conf/model.conf").is_file());
    }

    #[test]
    fn unzip_keeps_flat_archives() {
        let dir = tempfile::tempdir().unwrap();
        let z = make_zip(&[("libvosk.so", b"x"), ("vosk_api.h", b"y")]);
        unzip(&z, dir.path()).unwrap();
        assert!(dir.path().join("libvosk.so").is_file());
    }

    #[test]
    fn unzip_rejects_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let z = make_zip(&[("../evil.txt", b"x"), ("ok.txt", b"y")]);
        unzip(&z, &dir.path().join("out")).unwrap();
        assert!(!dir.path().join("evil.txt").exists());
        assert!(dir.path().join("out/ok.txt").is_file());
    }

    #[test]
    fn urls_exist_for_this_platform() {
        if cfg!(any(target_os = "linux", windows, target_os = "macos")) {
            assert!(library_url().is_some());
        }
    }
}
