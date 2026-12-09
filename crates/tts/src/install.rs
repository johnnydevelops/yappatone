//! Downloading and setting up the voice programs, so people don't have to.
//!
//! Everything goes into a folder Yappatone owns (`<data>/tools`), never system-wide:
//! * **OpenSAPI4**: the release archive for this system, which includes its voice data.
//! * **Piper**: the release archive, plus voices from the piper-voices catalog.
//! * **eSpeak NG**: on Linux and macOS the `espeak-ng` program that comes inside Piper's
//!   archive; on Windows the official installer, unpacked into the folder (no admin needed).

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use serde::Deserialize;

const OPENSAPI4_LATEST: &str = "https://api.github.com/repos/phyce/OpenSAPI4/releases/latest";
const PIPER_RELEASE: &str = "https://github.com/rhasspy/piper/releases/download/2023.11.14-2";
#[cfg(windows)]
const ESPEAK_MSI: &str = "https://github.com/espeak-ng/espeak-ng/releases/download/1.52.0/espeak-ng.msi";
const PIPER_VOICES: &str = "https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0";
/// The voice installed along with Piper.
pub const DEFAULT_PIPER_VOICE: &str = "en_US-lessac-medium";
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;

/// Progress callback: (bytes so far, total if known).
pub type Progress<'a> = &'a mut dyn FnMut(u64, Option<u64>);

/// Where installed tools live inside `tools_dir`.
pub fn opensapi4_dir(tools: &Path) -> PathBuf {
    tools.join("opensapi4")
}
pub fn piper_dir(tools: &Path) -> PathBuf {
    tools.join("piper")
}
pub fn piper_voices_dir(tools: &Path) -> PathBuf {
    tools.join("piper-voices")
}
pub fn espeak_dir(tools: &Path) -> PathBuf {
    tools.join("espeak")
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// Look for an executable by name anywhere under `dir`.
fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
                return Some(p);
            }
        }
    }
    None
}

/// Already-installed programs (for filling in settings at start).
pub fn installed_opensapi4(tools: &Path) -> Option<PathBuf> {
    find_file(&opensapi4_dir(tools), &exe("opensapi4"))
}
pub fn installed_piper(tools: &Path) -> Option<PathBuf> {
    find_file(&piper_dir(tools), &exe("piper"))
}
pub fn installed_espeak(tools: &Path) -> Option<PathBuf> {
    if cfg!(windows) { find_file(&espeak_dir(tools), "espeak-ng.exe") } else { find_file(&piper_dir(tools), "espeak-ng") }
}

/// Download a URL into memory, reporting progress; stops if `cancel` is set.
pub fn download(url: &str, progress: Progress, cancel: &AtomicBool) -> anyhow::Result<Vec<u8>> {
    let agent = crate::http::agent_with(crate::http::DEFAULT_USER_AGENT, Duration::from_secs(600));
    let resp = agent.get(url).call().with_context(|| format!("couldn't download {url}"))?;
    let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    let mut reader = resp.into_body().into_reader().take(MAX_DOWNLOAD);
    let mut out = Vec::with_capacity(total.unwrap_or(1 << 20) as usize);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        progress(out.len() as u64, total);
    }
    Ok(out)
}

/// A path inside an archive, made relative and safe (no `..`, no absolute paths).
fn safe_relative(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

/// Unpack a .tar.gz into `dest`.
pub fn untar_gz(data: &[u8], dest: &Path) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(Cursor::new(data)));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let Some(rel) = safe_relative(&entry.path()?) else { continue };
        let target = dest.join(rel);
        match entry.header().entry_type() {
            tar::EntryType::Directory => fs::create_dir_all(&target)?,
            tar::EntryType::Regular => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut f = fs::File::create(&target)?;
                std::io::copy(&mut entry, &mut f)?;
                #[cfg(unix)]
                if let Ok(mode) = entry.header().mode() {
                    set_mode(&target, mode & 0o755 | 0o600);
                }
            }
            tar::EntryType::Symlink => {
                // Only links pointing at a sibling file (e.g. libfoo.so -> libfoo.so.1).
                #[cfg(unix)]
                if let Some(link) = entry.link_name()?.and_then(|l| l.file_name().map(PathBuf::from)) {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let _ = fs::remove_file(&target);
                    std::os::unix::fs::symlink(link, &target)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Unpack a .zip into `dest`.
pub fn unzip(data: &[u8], dest: &Path) -> anyhow::Result<()> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data))?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(rel) = f.enclosed_name().as_deref().and_then(safe_relative) else { continue };
        let target = dest.join(rel);
        if f.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&target)?;
        std::io::copy(&mut f, &mut out)?;
        #[cfg(unix)]
        if let Some(mode) = f.unix_mode() {
            set_mode(&target, mode & 0o755 | 0o600);
        }
    }
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn md5_hex(data: &[u8]) -> String {
    use md5::Digest;
    md5::Md5::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Start from an empty folder, so a failed or old install never mixes with a new one.
fn fresh_dir(dir: &Path) -> anyhow::Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir)?;
    Ok(())
}

// ---------- OpenSAPI4 ----------

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

fn opensapi4_platform() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "arm") => "linux-armv7",
        ("windows", "x86_64") => "windows-x64",
        ("windows", "aarch64") => "windows-arm64",
        ("windows", "x86") => "windows-x86",
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x64",
        _ => return None,
    })
}

/// Download the latest OpenSAPI4 release for this system (program and voices), check it
/// against the release's checksums, and unpack it. Returns the program's path.
pub fn install_opensapi4(tools: &Path, progress: Progress, cancel: &AtomicBool) -> anyhow::Result<PathBuf> {
    let platform = opensapi4_platform().ok_or_else(|| anyhow!("OpenSAPI4 has no download for this system"))?;
    let agent = crate::http::agent_with(crate::http::DEFAULT_USER_AGENT, Duration::from_secs(30));
    let release: Release = serde_json::from_str(&agent.get(OPENSAPI4_LATEST).call()?.body_mut().read_to_string()?)?;
    let asset = release
        .assets
        .iter()
        .find(|a| a.name.contains(platform) && (a.name.ends_with(".tar.gz") || a.name.ends_with(".zip")))
        .ok_or_else(|| anyhow!("OpenSAPI4 {} has no download for {platform}", release.tag_name))?;
    let sums = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS")
        .and_then(|a| agent.get(&a.browser_download_url).call().ok()?.body_mut().read_to_string().ok());
    let data = download(&asset.browser_download_url, progress, cancel)?;
    if let Some(sums) = sums {
        let expected = sums.lines().find(|l| l.ends_with(&asset.name)).and_then(|l| l.split_whitespace().next());
        match expected {
            Some(h) if h.eq_ignore_ascii_case(&sha256_hex(&data)) => {}
            Some(_) => bail!("the OpenSAPI4 download is damaged (checksum mismatch); try again"),
            None => log::warn!("no checksum listed for {}", asset.name),
        }
    }
    let dir = opensapi4_dir(tools);
    fresh_dir(&dir)?;
    if asset.name.ends_with(".zip") { unzip(&data, &dir)? } else { untar_gz(&data, &dir)? }
    let program = installed_opensapi4(tools).ok_or_else(|| anyhow!("the OpenSAPI4 download has no opensapi4 program"))?;
    #[cfg(unix)]
    set_mode(&program, 0o755);
    Ok(program)
}

// ---------- Piper (and eSpeak on Linux/macOS) ----------

fn piper_asset() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "piper_linux_x86_64.tar.gz",
        ("linux", "aarch64") => "piper_linux_aarch64.tar.gz",
        ("linux", "arm") => "piper_linux_armv7l.tar.gz",
        ("windows", "x86_64") => "piper_windows_amd64.zip",
        ("macos", "aarch64") => "piper_macos_aarch64.tar.gz",
        ("macos", "x86_64") => "piper_macos_x64.tar.gz",
        _ => return None,
    })
}

/// Download and unpack Piper. Returns the program's path. On Linux and macOS this also
/// provides `espeak-ng` (see [`installed_espeak`]).
pub fn install_piper(tools: &Path, progress: Progress, cancel: &AtomicBool) -> anyhow::Result<PathBuf> {
    let asset = piper_asset().ok_or_else(|| anyhow!("Piper has no download for this system"))?;
    let data = download(&format!("{PIPER_RELEASE}/{asset}"), progress, cancel)?;
    let dir = piper_dir(tools);
    fresh_dir(&dir)?;
    if asset.ends_with(".zip") { unzip(&data, &dir)? } else { untar_gz(&data, &dir)? }
    let program = installed_piper(tools).ok_or_else(|| anyhow!("the Piper download has no piper program"))?;
    #[cfg(unix)]
    {
        set_mode(&program, 0o755);
        // Piper's archive ships espeak-ng without the execute bit.
        for name in ["espeak-ng", "piper_phonemize"] {
            if let Some(p) = find_file(&dir, name) {
                set_mode(&p, 0o755);
            }
        }
    }
    Ok(program)
}

/// Set up eSpeak NG. Returns the program's path.
pub fn install_espeak(tools: &Path, progress: Progress, cancel: &AtomicBool) -> anyhow::Result<PathBuf> {
    #[cfg(windows)]
    {
        let data = download(ESPEAK_MSI, progress, cancel)?;
        let dir = espeak_dir(tools);
        fresh_dir(&dir)?;
        let msi = dir.join("espeak-ng.msi");
        fs::write(&msi, &data)?;
        // An "administrative install" just unpacks the files; it doesn't install anything.
        let target = dir.join("files");
        let status = std::process::Command::new("msiexec")
            .arg("/a")
            .arg(&msi)
            .arg("/qn")
            .arg(format!("TARGETDIR={}", target.display()))
            .status()
            .context("couldn't run msiexec")?;
        let _ = fs::remove_file(&msi);
        if !status.success() {
            bail!("unpacking eSpeak NG failed ({status})");
        }
        installed_espeak(tools).ok_or_else(|| anyhow!("eSpeak NG unpacked, but espeak-ng.exe wasn't found"))
    }
    #[cfg(not(windows))]
    {
        // The espeak-ng program comes with Piper.
        if let Some(p) = installed_espeak(tools) {
            return Ok(p);
        }
        install_piper(tools, progress, cancel)?;
        installed_espeak(tools).ok_or_else(|| anyhow!("the Piper download has no espeak-ng program"))
    }
}

// ---------- Piper voices ----------

/// A voice in the piper-voices catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct PiperVoice {
    /// e.g. "en_US-lessac-medium"
    pub key: String,
    /// e.g. "English (United States), lessac, medium"
    pub label: String,
    pub bytes: u64,
    /// Catalog paths of the .onnx and .onnx.json files, with their MD5.
    files: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct CatalogVoice {
    name: String,
    quality: String,
    language: CatalogLanguage,
    files: std::collections::HashMap<String, CatalogFile>,
}

#[derive(Deserialize)]
struct CatalogLanguage {
    name_english: String,
    country_english: String,
}

#[derive(Deserialize)]
struct CatalogFile {
    size_bytes: u64,
    md5_digest: String,
}

/// Parse the piper-voices `voices.json` catalog.
pub fn parse_catalog(json: &str) -> anyhow::Result<Vec<PiperVoice>> {
    let map: std::collections::BTreeMap<String, CatalogVoice> = serde_json::from_str(json)?;
    let mut voices: Vec<PiperVoice> = map
        .into_iter()
        .map(|(key, v)| {
            let files: Vec<(String, String)> =
                v.files.iter().filter(|(p, _)| p.ends_with(".onnx") || p.ends_with(".onnx.json")).map(|(p, f)| (p.clone(), f.md5_digest.clone())).collect();
            let bytes = v.files.iter().filter(|(p, _)| p.ends_with(".onnx")).map(|(_, f)| f.size_bytes).sum();
            PiperVoice { key, label: format!("{} ({}), {}, {}", v.language.name_english, v.language.country_english, v.name, v.quality), bytes, files }
        })
        .collect();
    voices.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(voices)
}

/// The voices Piper can download.
pub fn piper_catalog() -> anyhow::Result<Vec<PiperVoice>> {
    let agent = crate::http::agent_with(crate::http::DEFAULT_USER_AGENT, Duration::from_secs(30));
    let json = agent.get(&format!("{PIPER_VOICES}/voices.json")).call()?.body_mut().with_config().limit(16 * 1024 * 1024).read_to_string()?;
    parse_catalog(&json)
}

/// Download a voice into `voices_dir`, checking each file's MD5.
pub fn install_piper_voice(voice: &PiperVoice, voices_dir: &Path, progress: Progress, cancel: &AtomicBool) -> anyhow::Result<()> {
    fs::create_dir_all(voices_dir)?;
    for (path, md5) in &voice.files {
        let name = Path::new(path).file_name().ok_or_else(|| anyhow!("bad catalog path {path}"))?;
        let data = download(&format!("{PIPER_VOICES}/{path}"), progress, cancel)?;
        if !md5_hex(&data).eq_ignore_ascii_case(md5) {
            bail!("the download of {} is damaged (checksum mismatch); try again", voice.key);
        }
        fs::write(voices_dir.join(name), data)?;
    }
    Ok(())
}

/// Install a catalog voice by key (e.g. the default voice).
pub fn install_piper_voice_by_key(key: &str, voices_dir: &Path, progress: Progress, cancel: &AtomicBool) -> anyhow::Result<()> {
    let voice = piper_catalog()?.into_iter().find(|v| v.key == key).ok_or_else(|| anyhow!("there's no Piper voice called {key}"))?;
    install_piper_voice(&voice, voices_dir, progress, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_paths() {
        assert!(safe_relative(Path::new("../etc/passwd")).is_none());
        assert!(safe_relative(Path::new("/etc/passwd")).is_none());
        assert_eq!(safe_relative(Path::new("./piper/piper")).unwrap(), PathBuf::from("piper/piper"));
    }

    #[test]
    fn tar_round_trip_keeps_exec_bit() {
        let dir = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, "tool/run", &b"hi"[..]).unwrap();
        let mut evil = tar::Header::new_gnu();
        evil.set_size(1);
        evil.set_mode(0o644);
        // tar refuses to *write* "../", so smuggle it in through the raw name field.
        evil.as_old_mut().name[..8].copy_from_slice(b"../evil\0");
        evil.set_cksum();
        builder.append(&evil, &b"x"[..]).unwrap();
        let data = builder.into_inner().unwrap().finish().unwrap();
        untar_gz(&data, dir.path()).unwrap();
        assert!(dir.path().join("tool/run").exists());
        assert!(!dir.path().parent().unwrap().join("evil").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dir.path().join("tool/run")).unwrap().permissions().mode() & 0o111, 0o111);
        }
    }

    #[test]
    fn parses_catalog() {
        let json = r#"{"en_US-lessac-medium":{"key":"en_US-lessac-medium","name":"lessac","language":{"code":"en_US","family":"en","region":"US","name_native":"English","name_english":"English","country_english":"United States"},"quality":"medium","num_speakers":1,"speaker_id_map":{},"files":{"en/en_US/lessac/medium/en_US-lessac-medium.onnx":{"size_bytes":63201294,"md5_digest":"abc"},"en/en_US/lessac/medium/en_US-lessac-medium.onnx.json":{"size_bytes":4885,"md5_digest":"def"},"en/en_US/lessac/medium/MODEL_CARD":{"size_bytes":351,"md5_digest":"x"}},"aliases":[]}}"#;
        let v = parse_catalog(json).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].label, "English (United States), lessac, medium");
        assert_eq!(v[0].bytes, 63_201_294);
        assert_eq!(v[0].files.len(), 2);
    }

    /// Downloads and runs the real thing into a temp folder (about 40 MB).
    #[test]
    #[ignore]
    fn installs_opensapi4_and_piper_live() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let p = install_opensapi4(dir.path(), &mut |_, _| {}, &cancel).unwrap();
        assert!(p.exists());
        let p = install_piper(dir.path(), &mut |_, _| {}, &cancel).unwrap();
        assert!(p.exists());
        assert!(installed_espeak(dir.path()).is_some() || cfg!(windows));
    }
}
