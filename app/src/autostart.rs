//! "Start Yappatone when I log in", using each system's own mechanism:
//! an XDG autostart entry on Linux, the per-user Run key on Windows, a LaunchAgent on macOS.
//! Started that way, Yappatone opens minimized (`--minimized`).

use std::path::PathBuf;

pub const MINIMIZED_FLAG: &str = "--minimized";

fn exe() -> anyhow::Result<PathBuf> {
    crate::desktop::launcher().ok_or_else(|| anyhow::anyhow!("couldn't find the program"))
}

#[cfg(target_os = "linux")]
fn entry_path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("autostart").join("yappatone.desktop"))
}

#[cfg(target_os = "linux")]
pub fn is_enabled() -> bool {
    entry_path().is_some_and(|p| p.exists())
}

/// If Yappatone starts at login, make that start this copy: the program may have moved
/// since it was switched on (a new version in another folder).
#[cfg(target_os = "linux")]
pub fn refresh() -> anyhow::Result<()> {
    let Some(path) = entry_path().filter(|p| p.exists()) else { return Ok(()) };
    let old = std::fs::read_to_string(&path)?;
    // Only the Exec line: the desktop keeps its own settings in this file too.
    let exec = exec_line()?;
    let new: String = old.lines().map(|l| format!("{}\n", if l.starts_with("Exec=") { &exec } else { l })).collect();
    if new != old {
        std::fs::write(path, new)?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn refresh() -> anyhow::Result<()> {
    if is_enabled() { set_enabled(true) } else { Ok(()) }
}

#[cfg(target_os = "linux")]
fn exec_line() -> anyhow::Result<String> {
    // Quote the program path for the Exec key (spec: double quotes, escape \\ " ` $).
    let exe = exe()?.display().to_string();
    let quoted: String = exe.chars().flat_map(|c| if matches!(c, '\\' | '"' | '`' | '$') { vec!['\\', c] } else { vec![c] }).collect();
    Ok(format!("Exec=\"{quoted}\" {MINIMIZED_FLAG}"))
}

#[cfg(target_os = "linux")]
pub fn set_enabled(on: bool) -> anyhow::Result<()> {
    let path = entry_path().ok_or_else(|| anyhow::anyhow!("couldn't find your config folder"))?;
    if !on {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().unwrap())?;
    let exec = exec_line()?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Yappatone\nComment=Voice changer, soundboard, text to speech and voice commands\n{exec}\nIcon=io.github.yappatone.Yappatone\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    );
    std::fs::write(path, entry)?;
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn reg(args: &[&str]) -> std::io::Result<std::process::ExitStatus> {
        Command::new("reg").args(args).creation_flags(CREATE_NO_WINDOW).status()
    }

    pub fn is_enabled() -> bool {
        reg(&["query", KEY, "/v", "Yappatone"]).is_ok_and(|s| s.success())
    }

    pub fn set_enabled(on: bool) -> anyhow::Result<()> {
        let status = if on {
            let value = format!("\"{}\" {}", super::exe()?.display(), super::MINIMIZED_FLAG);
            reg(&["add", KEY, "/v", "Yappatone", "/t", "REG_SZ", "/d", &value, "/f"])?
        } else {
            reg(&["delete", KEY, "/v", "Yappatone", "/f"])?
        };
        anyhow::ensure!(status.success() || !on, "Windows didn't accept the startup entry");
        Ok(())
    }
}

#[cfg(windows)]
pub use win::{is_enabled, set_enabled};

#[cfg(target_os = "macos")]
fn plist_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/LaunchAgents/io.github.yappatone.plist"))
}

#[cfg(target_os = "macos")]
pub fn is_enabled() -> bool {
    plist_path().is_some_and(|p| p.exists())
}

#[cfg(target_os = "macos")]
pub fn set_enabled(on: bool) -> anyhow::Result<()> {
    let path = plist_path().ok_or_else(|| anyhow::anyhow!("couldn't find your home folder"))?;
    if !on {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().unwrap())?;
    let exe = exe()?.display().to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>io.github.yappatone</string>\n  <key>ProgramArguments</key><array><string>{exe}</string><string>{MINIMIZED_FLAG}</string></array>\n  <key>RunAtLoad</key><true/>\n</dict></plist>\n"
    );
    std::fs::write(path, plist)?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn is_enabled() -> bool {
    false
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn set_enabled(_on: bool) -> anyhow::Result<()> {
    anyhow::bail!("starting at login isn't supported on this system")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn writes_and_removes_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: no other test reads or writes this variable.
        unsafe { std::env::set_var("XDG_CONFIG_HOME", dir.path()) };
        assert!(!super::is_enabled());
        super::set_enabled(true).unwrap();
        let text = std::fs::read_to_string(dir.path().join("autostart/yappatone.desktop")).unwrap();
        assert!(text.contains("--minimized") && text.contains("Exec=\""));
        assert!(super::is_enabled());
        // A copy that has moved takes the entry over, and leaves the rest of it alone.
        let path = dir.path().join("autostart/yappatone.desktop");
        std::fs::write(&path, "[Desktop Entry]\nExec=\"/old/yappatone\" --minimized\nHidden=true\n").unwrap();
        super::refresh().unwrap();
        let exec = super::exec_line().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("[Desktop Entry]\n{exec}\nHidden=true\n"));
        super::set_enabled(false).unwrap();
        // Switched off stays off.
        super::refresh().unwrap();
        assert!(!super::is_enabled());
    }
}
