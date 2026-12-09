//! The virtual microphone other apps (Discord, OBS, games…) record from.
//!
//! * **Linux:** Yappatone creates it itself with two PulseAudio modules (they work the same on
//!   PipeWire through pipewire-pulse): a null sink we play into, and a remapped source that
//!   shows up as a normal microphone called "Yappatone Virtual Mic".
//! * **Windows:** there's no way to add an audio device without a driver, so we use a virtual
//!   cable such as VB-CABLE: we play into "CABLE Input" and apps record from "CABLE Output".
//! * **macOS:** same idea with BlackHole (not wired up yet).

/// Name of the sink Yappatone plays the mic mix into.
pub const SINK_NAME: &str = "yappatone_sink";
/// Name of the virtual microphone source.
pub const SOURCE_NAME: &str = "yappatone_mic";
/// Shown in other apps' device lists.
pub const SOURCE_DESCRIPTION: &str = "Yappatone Virtual Mic";
pub const SINK_DESCRIPTION: &str = "Yappatone Output (internal)";

/// Where to get a virtual cable on systems where we can't create one.
pub const VB_CABLE_URL: &str = "https://vb-audio.com/Cable/";
pub const BLACKHOLE_URL: &str = "https://existential.audio/blackhole/";

/// True for devices that are Yappatone's own virtual mic, which must never be used as the
/// input (it would feed the output back into itself).
pub fn is_own_device(id_or_name: &str) -> bool {
    let s = id_or_name.to_ascii_lowercase();
    s.contains(SINK_NAME) || s.contains(SOURCE_NAME) || s.contains("yappatone")
}

/// Does a device name look like a virtual cable's playback side?
pub fn looks_like_virtual_cable(name: &str) -> bool {
    let s = name.to_ascii_lowercase();
    s.contains("cable input") || s.contains("blackhole") || s.contains("voicemeeter input") || s.contains("voicemeeter vaio")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmicState {
    /// The virtual mic exists. `ours` is true when this run created it (and will remove it).
    Ready { ours: bool },
    Missing,
    /// This platform needs a third-party virtual cable.
    NeedsCable { url: &'static str },
    Error(String),
}

#[cfg(target_os = "linux")]
mod imp {
    use std::process::Command;

    use super::*;

    fn pactl(args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new("pactl")
            .args(args)
            .output()
            .map_err(|e| anyhow::anyhow!("couldn't run pactl ({e}). Install pulseaudio-utils (or pipewire-pulse)."))?;
        if !out.status.success() {
            anyhow::bail!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn exists(kind: &str, name: &str) -> anyhow::Result<bool> {
        let list = pactl(&["list", "short", kind])?;
        Ok(list.lines().any(|l| l.split('\t').nth(1) == Some(name)))
    }

    /// Owns the modules this run loaded.
    #[derive(Debug, Default)]
    pub struct VirtualMic {
        modules: Vec<u32>,
    }

    impl VirtualMic {
        pub fn state(&self) -> VmicState {
            match (exists("sinks", SINK_NAME), exists("sources", SOURCE_NAME)) {
                (Ok(true), Ok(true)) => VmicState::Ready { ours: !self.modules.is_empty() },
                (Ok(_), Ok(_)) => VmicState::Missing,
                (Err(e), _) | (_, Err(e)) => VmicState::Error(e.to_string()),
            }
        }

        /// Create the sink and the mic, unless they already exist.
        pub fn create(&mut self) -> anyhow::Result<()> {
            if !exists("sinks", SINK_NAME)? {
                let id = pactl(&[
                    "load-module",
                    "module-null-sink",
                    &format!("sink_name={SINK_NAME}"),
                    "rate=48000",
                    "channels=2",
                    &format!("sink_properties=device.description=\"{SINK_DESCRIPTION}\""),
                ])?;
                self.modules.push(id.trim().parse()?);
            }
            if !exists("sources", SOURCE_NAME)? {
                let id = pactl(&[
                    "load-module",
                    "module-remap-source",
                    &format!("master={SINK_NAME}.monitor"),
                    &format!("source_name={SOURCE_NAME}"),
                    &format!("source_properties=device.description=\"{SOURCE_DESCRIPTION}\""),
                ])?;
                self.modules.push(id.trim().parse()?);
            }
            Ok(())
        }

        /// Remove what this run created (in reverse order).
        pub fn remove(&mut self) {
            for id in self.modules.drain(..).rev() {
                if let Err(e) = pactl(&["unload-module", &id.to_string()]) {
                    log::warn!("removing virtual mic module {id}: {e}");
                }
            }
        }

        /// Remove the virtual mic even if an earlier run created it.
        pub fn remove_any(&mut self) -> anyhow::Result<()> {
            self.remove();
            let modules = pactl(&["list", "short", "modules"])?;
            let mut ids: Vec<u32> = modules
                .lines()
                .filter(|l| l.contains(&format!("sink_name={SINK_NAME}")) || l.contains(&format!("source_name={SOURCE_NAME}")))
                .filter_map(|l| l.split('\t').next()?.parse().ok())
                .collect();
            ids.sort_unstable();
            for id in ids.into_iter().rev() {
                pactl(&["unload-module", &id.to_string()])?;
            }
            Ok(())
        }

        /// Forget the modules so they outlive the app ("keep virtual mic").
        pub fn keep(&mut self) {
            self.modules.clear();
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct VirtualMic {
        _private: (),
    }

    impl VirtualMic {
        pub fn state(&self) -> VmicState {
            #[cfg(target_os = "macos")]
            return VmicState::NeedsCable { url: BLACKHOLE_URL };
            #[cfg(not(target_os = "macos"))]
            VmicState::NeedsCable { url: VB_CABLE_URL }
        }
        pub fn create(&mut self) -> anyhow::Result<()> {
            anyhow::bail!("this system needs a virtual audio cable; see {}", VB_CABLE_URL)
        }
        pub fn remove(&mut self) {}
        pub fn remove_any(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        pub fn keep(&mut self) {}
    }
}

pub use imp::VirtualMic;
