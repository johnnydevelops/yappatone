//! App audio passthrough: play chosen applications' sound through the virtual mic.
//!
//! On Linux (PulseAudio or PipeWire) Yappatone creates a private sink, "Yappatone App Audio",
//! moves the chosen apps' streams onto it, and records it as a second input that's mixed into
//! the mic (and into your headphones, so you still hear the app). When an app is released its
//! streams go back to where they were. Other systems need per-app capture APIs (not yet).

/// Sink the chosen apps play into.
pub const SINK_NAME: &str = "yappatone_app_audio";
/// Source Yappatone records the apps from.
pub const SOURCE_NAME: &str = "yappatone_app_audio_in";
pub const SINK_DESCRIPTION: &str = "Yappatone App Audio";

/// One application playing audio (it may have several streams).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppAudio {
    /// What identifies the app across its streams (the binary, or the app name).
    pub key: String,
    pub name: String,
    /// What it's playing, if it says ("Playback", a song title…).
    pub detail: String,
    /// Its stream ids.
    pub streams: Vec<u32>,
    /// All its streams are on the passthrough sink.
    pub passed: bool,
}

pub fn supported() -> bool {
    cfg!(any(target_os = "linux", windows))
}

/// On Windows the apps keep playing to your speakers; only a copy goes to the mic.
pub fn moves_apps() -> bool {
    cfg!(target_os = "linux")
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::process::Command;

    use serde::Deserialize;

    use super::*;

    fn pactl(args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new("pactl")
            .args(args)
            .output()
            .map_err(|e| anyhow::anyhow!("couldn't run pactl ({e}). Install pulseaudio-utils or pipewire-pulse."))?;
        if !out.status.success() {
            anyhow::bail!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[derive(Deserialize)]
    struct SinkInput {
        index: u32,
        sink: u32,
        #[serde(default)]
        properties: HashMap<String, serde_json::Value>,
    }

    #[derive(Deserialize)]
    struct Sink {
        index: u32,
        name: String,
    }

    fn prop(p: &HashMap<String, serde_json::Value>, k: &str) -> Option<String> {
        p.get(k).and_then(|v| v.as_str()).map(str::to_string).filter(|s| !s.is_empty())
    }

    fn sinks() -> anyhow::Result<Vec<Sink>> {
        Ok(serde_json::from_str(&pactl(&["-f", "json", "list", "sinks", "short"])?)?)
    }

    fn sink_index(name: &str) -> Option<u32> {
        sinks().ok()?.into_iter().find(|s| s.name == name).map(|s| s.index)
    }

    /// Group sink inputs into apps.
    pub(super) fn parse_apps(json: &str, pass_sink: Option<u32>, own_pid: u32) -> anyhow::Result<Vec<AppAudio>> {
        let inputs: Vec<SinkInput> = serde_json::from_str(json)?;
        let mut apps: Vec<AppAudio> = Vec::new();
        for i in inputs {
            let p = &i.properties;
            if prop(p, "application.process.id").and_then(|s| s.parse::<u32>().ok()) == Some(own_pid) {
                continue;
            }
            // Our own streams don't always carry our pid (PipeWire native streams).
            let is_ours = |k: &str| prop(p, k).is_some_and(|v| v.to_ascii_lowercase().contains("yappatone"));
            if is_ours("application.process.binary") || is_ours("application.name") || is_ours("node.name") {
                continue;
            }
            let name = prop(p, "application.name").or_else(|| prop(p, "node.name")).unwrap_or_else(|| format!("Stream {}", i.index));
            let key = prop(p, "application.process.binary").unwrap_or_else(|| name.clone());
            let detail = prop(p, "media.name").unwrap_or_default();
            let on_pass = Some(i.sink) == pass_sink;
            match apps.iter_mut().find(|a| a.key == key) {
                Some(a) => {
                    a.streams.push(i.index);
                    a.passed &= on_pass;
                    if a.detail.is_empty() || a.detail == "Playback" {
                        a.detail = detail;
                    }
                }
                None => apps.push(AppAudio { key, name, detail, streams: vec![i.index], passed: on_pass }),
            }
        }
        apps.sort_by_key(|a| a.name.to_lowercase());
        Ok(apps)
    }

    /// Owns the passthrough sink and remembers where moved streams came from.
    #[derive(Debug, Default)]
    pub struct Passthrough {
        modules: Vec<u32>,
        /// Stream id → the sink it was on.
        origin: HashMap<u32, String>,
    }

    impl Passthrough {
        pub fn is_ready(&self) -> bool {
            sink_index(SINK_NAME).is_some()
        }

        /// Create the sink and its recording source, unless they exist.
        pub fn ensure(&mut self) -> anyhow::Result<()> {
            if sink_index(SINK_NAME).is_none() {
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
            let sources = pactl(&["list", "short", "sources"])?;
            if !sources.lines().any(|l| l.split('\t').nth(1) == Some(SOURCE_NAME)) {
                let id = pactl(&[
                    "load-module",
                    "module-remap-source",
                    &format!("master={SINK_NAME}.monitor"),
                    &format!("source_name={SOURCE_NAME}"),
                    "source_properties=device.description=\"Yappatone App Audio (input)\"",
                ])?;
                self.modules.push(id.trim().parse()?);
            }
            Ok(())
        }

        /// Apps playing audio right now.
        pub fn apps(&self) -> anyhow::Result<Vec<AppAudio>> {
            let json = pactl(&["-f", "json", "list", "sink-inputs"])?;
            parse_apps(&json, sink_index(SINK_NAME), std::process::id())
        }

        /// Move an app's streams onto the passthrough sink.
        pub fn capture(&mut self, app: &AppAudio) -> anyhow::Result<()> {
            self.ensure()?;
            let names: HashMap<u32, String> = sinks()?.into_iter().map(|s| (s.index, s.name)).collect();
            let inputs: Vec<SinkInput> = serde_json::from_str(&pactl(&["-f", "json", "list", "sink-inputs"])?)?;
            for i in inputs.iter().filter(|i| app.streams.contains(&i.index)) {
                if let Some(from) = names.get(&i.sink).filter(|n| n.as_str() != SINK_NAME) {
                    self.origin.insert(i.index, from.clone());
                }
                pactl(&["move-sink-input", &i.index.to_string(), SINK_NAME])?;
            }
            Ok(())
        }

        /// Put an app's streams back where they were (or on the default output).
        pub fn release(&mut self, app: &AppAudio) {
            for s in &app.streams {
                let to = self.origin.remove(s).unwrap_or_else(|| "@DEFAULT_SINK@".into());
                if let Err(e) = pactl(&["move-sink-input", &s.to_string(), &to]) {
                    log::warn!("returning stream {s}: {e:#}");
                }
            }
        }

        /// Release every app and remove the sink (on exit).
        pub fn shutdown(&mut self) {
            if let Ok(apps) = self.apps() {
                for a in apps.iter().filter(|a| a.passed) {
                    self.release(a);
                }
            }
            for id in self.modules.drain(..).rev() {
                let _ = pactl(&["unload-module", &id.to_string()]);
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::engine::passthrough_win as win;

    #[derive(Debug, Default)]
    pub struct Passthrough {
        _private: (),
    }

    impl Passthrough {
        pub fn is_ready(&self) -> bool {
            true
        }
        pub fn ensure(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        pub fn apps(&self) -> anyhow::Result<Vec<AppAudio>> {
            win::apps()
        }
        pub fn capture(&mut self, app: &AppAudio) -> anyhow::Result<()> {
            win::capture(app);
            Ok(())
        }
        pub fn release(&mut self, app: &AppAudio) {
            win::release(app);
        }
        pub fn shutdown(&mut self) {
            win::release_all();
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Passthrough {
        _private: (),
    }

    impl Passthrough {
        pub fn is_ready(&self) -> bool {
            false
        }
        pub fn ensure(&mut self) -> anyhow::Result<()> {
            anyhow::bail!("app audio passthrough isn't available on this system yet")
        }
        pub fn apps(&self) -> anyhow::Result<Vec<AppAudio>> {
            Ok(Vec::new())
        }
        pub fn capture(&mut self, _app: &AppAudio) -> anyhow::Result<()> {
            self.ensure()
        }
        pub fn release(&mut self, _app: &AppAudio) {}
        pub fn shutdown(&mut self) {}
    }
}

pub use imp::Passthrough;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn groups_streams_by_app() {
        let json = r#"[
          {"index":1,"sink":10,"properties":{"application.name":"Firefox","application.process.binary":"firefox","media.name":"Song A","application.process.id":"100"}},
          {"index":2,"sink":99,"properties":{"application.name":"Firefox","application.process.binary":"firefox","media.name":"Playback","application.process.id":"100"}},
          {"index":3,"sink":99,"properties":{"application.name":"mpv","application.process.binary":"mpv","media.name":"clip.mp4","application.process.id":"200"}},
          {"index":4,"sink":10,"properties":{"application.name":"Yappatone","application.process.id":"42"}}
        ]"#;
        let apps = super::imp::parse_apps(json, Some(99), 42).unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "Firefox");
        assert_eq!(apps[0].streams, vec![1, 2]);
        assert!(!apps[0].passed, "only one of two streams is on the passthrough sink");
        assert_eq!(apps[0].detail, "Song A");
        assert!(apps[1].passed);
    }
}
