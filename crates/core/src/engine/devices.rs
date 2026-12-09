//! Audio hosts and devices.

use cpal::traits::{DeviceTrait, HostTrait};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEntry {
    /// Stable id to save in settings (empty = system default).
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Looks like speakers rather than headphones (for the feedback warning).
    pub is_speaker: bool,
    /// A virtual cable or Yappatone's own device.
    pub is_virtual: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DeviceList {
    pub host: String,
    pub inputs: Vec<DeviceEntry>,
    pub outputs: Vec<DeviceEntry>,
}

/// Names of the audio systems available here ("PipeWire", "PulseAudio", "ALSA", "WASAPI"…).
pub fn hosts() -> Vec<String> {
    cpal::available_hosts().into_iter().map(|h| h.name().to_string()).collect()
}

pub fn host_by_name(name: Option<&str>) -> cpal::Host {
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        for id in cpal::available_hosts() {
            if id.name().eq_ignore_ascii_case(name)
                && let Ok(h) = cpal::host_from_id(id) {
                    return h;
                }
        }
        log::warn!("audio host {name} isn't available, using the default");
    }
    cpal::default_host()
}

pub fn device_id(d: &cpal::Device) -> String {
    d.id().map(|i| i.id().to_string()).unwrap_or_else(|_| d.to_string())
}

pub fn device_name(d: &cpal::Device) -> String {
    let name = d.description().map(|desc| desc.name().to_string()).unwrap_or_else(|_| d.to_string());
    // PipeWire exposes "follow the system default" nodes under these ids.
    match name.as_str() {
        "default_input" | "input_default" | "default_output" | "output_default" | "sink_default" => "System default".into(),
        _ => name,
    }
}

fn entry(d: &cpal::Device) -> DeviceEntry {
    let name = device_name(d);
    let id = device_id(d);
    let kind = d.description().map(|desc| desc.device_type()).unwrap_or_default();
    DeviceEntry {
        is_speaker: matches!(kind, cpal::DeviceType::Speaker),
        is_virtual: matches!(kind, cpal::DeviceType::Virtual)
            || super::vmic::looks_like_virtual_cable(&name)
            || super::vmic::is_own_device(&id),
        id,
        name,
    }
}

pub fn list(host_name: Option<&str>) -> DeviceList {
    let host = host_by_name(host_name);
    let mut list = DeviceList { host: host.id().name().to_string(), ..Default::default() };
    if let Ok(devs) = host.input_devices() {
        list.inputs = devs.map(|d| entry(&d)).collect();
    }
    if let Ok(devs) = host.output_devices() {
        list.outputs = devs.map(|d| entry(&d)).collect();
    }
    list
}

pub fn find(host: &cpal::Host, id: &str, input: bool) -> Option<cpal::Device> {
    let devs: Vec<cpal::Device> = if input {
        host.input_devices().ok()?.collect()
    } else {
        host.output_devices().ok()?.collect()
    };
    devs.iter()
        .find(|d| device_id(d) == id)
        .or_else(|| devs.iter().find(|d| device_name(d) == id))
        .cloned()
}

/// The input to use: the chosen one, else the default, but never Yappatone's own virtual mic.
pub fn resolve_input(host: &cpal::Host, id: Option<&str>) -> Option<cpal::Device> {
    if let Some(id) = id.filter(|s| !s.is_empty()) {
        if let Some(d) = find(host, id, true) {
            return Some(d);
        }
        log::warn!("input device {id} not found, using the default");
    }
    let default = host.default_input_device();
    if let Some(d) = &default {
        let id = device_id(d);
        let name = device_name(d);
        if !super::vmic::is_own_device(&id) && !super::vmic::is_own_device(&name) {
            return default;
        }
    }
    // The default input is our own virtual mic: pick the first real one instead.
    host.input_devices()
        .ok()?
        .find(|d| !super::vmic::is_own_device(&device_id(d)) && !super::vmic::is_own_device(&device_name(d)) && !device_id(d).ends_with(".monitor"))
}

pub fn resolve_output(host: &cpal::Host, id: Option<&str>) -> Option<cpal::Device> {
    match id.filter(|s| !s.is_empty()) {
        Some(id) => find(host, id, false),
        None => host.default_output_device(),
    }
}
