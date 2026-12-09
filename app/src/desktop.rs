//! Linux desktop integration: an app-menu entry and icon in the user's own folders.
//!
//! Besides putting Yappatone in the app menu, the entry is what lets the desktop portal accept
//! its app id, which global shortcuts on Wayland need. It's rewritten whenever the program
//! moves, so it always points at the copy that's running.

#[cfg(target_os = "linux")]
pub const APP_ID: &str = "io.github.yappatone.Yappatone";

#[cfg(target_os = "linux")]
const ICON: &str = include_str!("../../packaging/linux/io.github.yappatone.Yappatone.svg");

/// The program to start: the AppImage file when running from one (its contents move to a
/// new temporary folder on every run), otherwise this executable.
pub fn launcher() -> Option<std::path::PathBuf> {
    std::env::var_os("APPIMAGE").map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok())
}

/// `portable`: keep the entry out of the app menu (it's still needed for global hotkeys).
#[cfg(target_os = "linux")]
pub fn ensure_entry(portable: bool) {
    use std::path::PathBuf;
    let Some(data) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    else {
        return;
    };
    let Some(exe) = launcher() else { return };
    let exe = exe.display().to_string();
    let quoted: String = exe.chars().flat_map(|c| if matches!(c, '\\' | '"' | '`' | '$') { vec!['\\', c] } else { vec![c] }).collect();
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Yappatone\nGenericName=Voice Changer\nComment=Voice changer, soundboard, text to speech and voice commands\nExec=\"{quoted}\"\nIcon={APP_ID}\nTerminal=false\nCategories=AudioVideo;Audio;Utility;\nKeywords=voice;changer;soundboard;tts;microphone;\nStartupWMClass=yappatone\n{}",
        if portable { "NoDisplay=true\n" } else { "" }
    );
    let write_if_changed = |path: PathBuf, content: &str| {
        if std::fs::read_to_string(&path).ok().as_deref() == Some(content) {
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, content) {
            log::warn!("couldn't write {}: {e}", path.display());
        }
    };
    write_if_changed(data.join("applications").join(format!("{APP_ID}.desktop")), &entry);
    write_if_changed(data.join("icons/hicolor/scalable/apps").join(format!("{APP_ID}.svg")), ICON);
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_entry(_portable: bool) {}
