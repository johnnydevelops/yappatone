//! Windows app audio passthrough with process loopback (Windows 10 version 2004 or newer).
//!
//! Unlike on Linux, the apps keep playing to your speakers; Yappatone records a copy of each
//! chosen app's output and mixes them into the mic. The chosen process ids live in [`TARGETS`];
//! a capture thread owned by the engine follows that list.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use rtrb::Producer;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{IUnknown, Interface, PWSTR, implement};

use super::passthrough::AppAudio;

/// Process ids whose audio is passed through.
pub static TARGETS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn targets() -> Vec<u32> {
    TARGETS.lock().map(|t| t.clone()).unwrap_or_default()
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let h: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned())
    }
}

/// Apps with an audio session on the default output device.
pub fn apps() -> anyhow::Result<Vec<AppAudio>> {
    unsafe {
        let _com = ComGuard::new();
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        let own = std::process::id();
        let chosen = targets();
        let mut apps: Vec<AppAudio> = Vec::new();
        for i in 0..sessions.GetCount()? {
            let Ok(control) = sessions.GetSession(i) else { continue };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
            let Ok(pid) = control2.GetProcessId() else { continue };
            // 0 is "System sounds".
            if pid == 0 || pid == own {
                continue;
            }
            let Some(name) = process_name(pid) else { continue };
            if name.to_ascii_lowercase().contains("yappatone") {
                continue;
            }
            let detail = control
                .GetDisplayName()
                .ok()
                .map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                })
                .filter(|s| !s.is_empty() && !s.starts_with('@'))
                .unwrap_or_default();
            let key = name.to_ascii_lowercase();
            match apps.iter_mut().find(|a| a.key == key) {
                Some(a) => {
                    if !a.streams.contains(&pid) {
                        a.streams.push(pid);
                    }
                    a.passed &= chosen.contains(&pid);
                }
                None => apps.push(AppAudio { key, name, detail, streams: vec![pid], passed: chosen.contains(&pid) }),
            }
        }
        apps.sort_by_key(|a| a.name.to_lowercase());
        Ok(apps)
    }
}

pub fn capture(app: &AppAudio) {
    if let Ok(mut t) = TARGETS.lock() {
        for pid in &app.streams {
            if !t.contains(pid) {
                t.push(*pid);
            }
        }
    }
}

pub fn release(app: &AppAudio) {
    if let Ok(mut t) = TARGETS.lock() {
        t.retain(|p| !app.streams.contains(p));
    }
}

pub fn release_all() {
    if let Ok(mut t) = TARGETS.lock() {
        t.clear();
    }
}

struct ComGuard(bool);

impl ComGuard {
    fn new() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completion {
    done: Mutex<Option<mpsc::Sender<windows::core::Result<IUnknown>>>>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(&self, op: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let result = (|| unsafe {
            let op = op.ok()?;
            let mut hr = windows::core::HRESULT(0);
            let mut unknown: Option<IUnknown> = None;
            op.GetActivateResult(&mut hr, &mut unknown)?;
            hr.ok()?;
            unknown.ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))
        })();
        if let Some(tx) = self.done.lock().ok().and_then(|mut d| d.take()) {
            let _ = tx.send(result);
        }
        Ok(())
    }
}

/// A capture client recording one process (and its children).
struct ProcessCapture {
    pid: u32,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    pending: Vec<f32>,
}

impl ProcessCapture {
    fn open(pid: u32, rate: u32) -> windows::core::Result<Self> {
        unsafe {
            let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                        TargetProcessId: pid,
                        ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                    },
                },
            };
            let prop = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_BLOB,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: PROPVARIANT_0_0_0 {
                            blob: BLOB { cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, pBlobData: &mut params as *mut _ as *mut u8 },
                        },
                    }),
                },
            };
            let (tx, rx) = mpsc::channel();
            let handler: IActivateAudioInterfaceCompletionHandler = Completion { done: Mutex::new(Some(tx)) }.into();
            let _op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&prop), &handler)?;
            let unknown = rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))??;
            let client: IAudioClient = unknown.cast()?;
            // Process loopback can't report a mix format; ask for 16-bit stereo at our rate.
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 2,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 4,
                nBlockAlign: 4,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                2_000_000,
                0,
                &format,
                None,
            )?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            Ok(Self { pid, client, capture, pending: Vec::new() })
        }
    }

    /// Move everything waiting into `pending` (interleaved stereo f32).
    fn drain(&mut self) -> windows::core::Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize * 2;
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    self.pending.extend(std::iter::repeat_n(0.0, n));
                } else {
                    let samples = std::slice::from_raw_parts(data as *const i16, n);
                    self.pending.extend(samples.iter().map(|s| *s as f32 / 32768.0));
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }
}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Runs until `stop` is set: follows [`TARGETS`], captures each process and pushes the mix.
pub fn spawn_capture(mut tx: Producer<f32>, rate: u32, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let _com = ComGuard::new();
        let mut clients: Vec<ProcessCapture> = Vec::new();
        let mut failed: Vec<u32> = Vec::new();
        let mut mix: Vec<f32> = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            let wanted = targets();
            clients.retain(|c| wanted.contains(&c.pid));
            failed.retain(|p| wanted.contains(p));
            for pid in &wanted {
                if clients.iter().any(|c| c.pid == *pid) || failed.contains(pid) {
                    continue;
                }
                match ProcessCapture::open(*pid, rate) {
                    Ok(c) => clients.push(c),
                    Err(e) => {
                        log::warn!("app audio: couldn't capture process {pid}: {e}");
                        failed.push(*pid);
                    }
                }
            }
            for c in clients.iter_mut() {
                if let Err(e) = c.drain() {
                    log::warn!("app audio: process {} stopped: {e}", c.pid);
                    c.pending.clear();
                }
            }
            // Mix what every client has; a quiet app just contributes nothing.
            let len = clients.iter().map(|c| c.pending.len()).max().unwrap_or(0);
            if len > 0 {
                mix.clear();
                mix.resize(len, 0.0);
                for c in clients.iter_mut() {
                    for (m, s) in mix.iter_mut().zip(c.pending.drain(..)) {
                        *m += s;
                    }
                }
                let _ = tx.push_partial_slice(&mix);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })
}
