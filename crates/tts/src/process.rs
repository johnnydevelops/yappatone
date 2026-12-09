//! Running the external programs some engines use.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::Context;

use crate::{Cancel, Cancelled};

/// Find a program: `configured` if given (and it exists), else each of `names` on the PATH.
pub(crate) fn find_program(configured: Option<&Path>, names: &[&str]) -> Option<PathBuf> {
    if let Some(p) = configured {
        return p.is_file().then(|| p.to_path_buf());
    }
    names.iter().find_map(|n| which(n))
}

/// Look a program up on the PATH, adding the Windows executable extensions.
pub(crate) fn which(name: &str) -> Option<PathBuf> {
    let candidate = Path::new(name);
    if candidate.components().count() > 1 {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
        std::iter::once(String::new()).chain(pathext.split(';').map(|e| e.to_ascii_lowercase())).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let p = dir.join(format!("{name}{ext}"));
            if is_executable(&p) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

/// A command with stdin/stdout/stderr piped and no console window on Windows.
pub(crate) fn command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Run `cmd`, write `input` to its stdin, and return its stdout.
/// Kills the program if `cancel` is set; fails with its stderr if it exits unsuccessfully.
pub(crate) fn run(mut cmd: Command, input: &[u8], cancel: &Cancel) -> anyhow::Result<Vec<u8>> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd.spawn().with_context(|| format!("couldn't start {program}"))?;

    let mut stdin = child.stdin.take().context("no stdin")?;
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        // A program that exits early closes its stdin; that isn't our error to report.
        let _ = stdin.write_all(&input);
    });
    let mut stdout = child.stdout.take().context("no stdout")?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        stdout.read_to_end(&mut out).map(|_| out)
    });
    let mut stderr = child.stderr.take().context("no stderr")?;
    let err_reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stderr.read_to_end(&mut out);
        out
    });

    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow::anyhow!(Cancelled));
        }
        match child.try_wait()? {
            Some(status) => break status,
            None => std::thread::sleep(Duration::from_millis(15)),
        }
    };
    let _ = writer.join();
    let out = reader.join().map_err(|_| anyhow::anyhow!("reader thread panicked"))??;
    let err = err_reader.join().unwrap_or_default();
    if !status.success() {
        let msg = String::from_utf8_lossy(&err);
        let msg = msg.trim();
        anyhow::bail!(
            "{program} failed ({status}){}{}",
            if msg.is_empty() { "" } else { ": " },
            last_lines(msg, 5)
        );
    }
    Ok(out)
}

/// Run a program without input and return its stdout as text.
pub(crate) fn run_text(cmd: Command) -> anyhow::Result<String> {
    let out = run(cmd, &[], &Cancel::new())?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_configured_program() {
        assert_eq!(find_program(Some(Path::new("/definitely/not/here")), &["sh"]), None);
    }

    #[cfg(unix)]
    #[test]
    fn runs_programs() {
        let mut cmd = command("cat");
        cmd.arg("-");
        let out = run(cmd, b"hello", &Cancel::new()).unwrap();
        assert_eq!(out, b"hello");

        let mut cmd = command("sh");
        cmd.args(["-c", "echo oops >&2; exit 3"]);
        let err = run(cmd, b"", &Cancel::new()).unwrap_err().to_string();
        assert!(err.contains("oops"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn cancel_kills() {
        let cancel = Cancel::new();
        cancel.cancel();
        let mut cmd = command("sleep");
        cmd.arg("10");
        let err = run(cmd, b"", &cancel).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some());
    }
}
