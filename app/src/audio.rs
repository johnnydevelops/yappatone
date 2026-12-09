//! Owns the audio engine and the virtual mic, and turns settings into an engine config.

use std::sync::Arc;

use yappatone_core::chain::{Chain, ChainSpec};
use yappatone_core::dsp::ModuleFactory;
use yappatone_core::engine::devices::{self, DeviceList};
use yappatone_core::engine::vmic::{self, VirtualMic, VmicState};
use yappatone_core::engine::{ChainSlot, Engine, EngineCmd, EngineConfig, EngineInfo, Flags, Levels, Returned, Stats};

pub struct Audio {
    engine: Option<Engine>,
    pub vmic: VirtualMic,
    pub devices: DeviceList,
    pub error: Option<String>,
    idle_stats: Arc<Stats>,
}

impl Audio {
    pub fn new() -> Self {
        Self { engine: None, vmic: VirtualMic::default(), devices: DeviceList::default(), error: None, idle_stats: Arc::new(Stats::default()) }
    }

    pub fn refresh_devices(&mut self, host: Option<&str>) {
        self.devices = devices::list(host);
    }

    /// The config to actually start with: fills in the automatic virtual-mic output.
    pub fn effective_config(&self, cfg: &EngineConfig, mic_output_off: bool) -> EngineConfig {
        let mut cfg = cfg.clone();
        if mic_output_off {
            cfg.mic_output = None;
        } else if cfg.mic_output.as_deref().is_none_or(str::is_empty) {
            cfg.mic_output = self.auto_mic_output();
        }
        cfg
    }

    /// Yappatone's own sink on Linux, or a virtual cable if one is installed.
    pub fn auto_mic_output(&self) -> Option<String> {
        if cfg!(target_os = "linux") && matches!(self.vmic.state(), VmicState::Ready { .. }) {
            return Some(vmic::SINK_NAME.to_string());
        }
        self.devices.outputs.iter().find(|d| vmic::looks_like_virtual_cable(&d.name)).map(|d| d.id.clone())
    }

    /// (Re)start the engine. On failure the app keeps running without audio and shows why.
    pub fn start(&mut self, cfg: &EngineConfig) {
        self.engine = None;
        match Engine::start(cfg) {
            Ok(e) => {
                for w in &e.info().warnings {
                    log::warn!("{w}");
                }
                self.engine = Some(e);
                self.error = None;
            }
            Err(e) => {
                log::error!("audio engine: {e:#}");
                self.error = Some(format!("{e:#}"));
            }
        }
    }

    pub fn stop(&mut self) {
        self.engine = None;
    }

    pub fn engine(&self) -> Option<&Engine> {
        self.engine.as_ref()
    }

    pub fn info(&self) -> Option<&EngineInfo> {
        self.engine.as_ref().map(|e| e.info())
    }

    pub fn stats(&self) -> &Arc<Stats> {
        self.engine.as_ref().map(|e| e.stats()).unwrap_or(&self.idle_stats)
    }

    pub fn sample_rate(&self) -> f32 {
        self.engine.as_ref().map(|e| e.sample_rate() as f32).unwrap_or(48_000.0)
    }

    pub fn send(&self, cmd: EngineCmd) {
        if let Some(e) = &self.engine
            && !e.send(cmd) {
                log::warn!("audio command queue full");
            }
    }

    pub fn poll(&self) -> Vec<Returned> {
        self.engine.as_ref().map(|e| e.poll()).unwrap_or_default()
    }

    /// Build a chain off the audio thread and hand it over. Returns build errors.
    pub fn set_chain(&self, slot: ChainSlot, spec: &ChainSpec, factory: &ModuleFactory) -> Vec<String> {
        let (chain, errors) = Chain::build(spec, factory, self.sample_rate(), 512);
        self.send(EngineCmd::SetChain(slot, Box::new(chain)));
        errors
    }

    pub fn set_flags(&self, flags: Flags) {
        self.send(EngineCmd::SetFlags(flags));
    }

    pub fn set_levels(&self, levels: Levels) {
        self.send(EngineCmd::SetLevels(levels));
    }
}

impl Default for Audio {
    fn default() -> Self {
        Self::new()
    }
}
