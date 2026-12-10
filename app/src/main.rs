//! Yappatone: a voice changer, soundboard, text-to-speech and voice-command app.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod audio;
mod autostart;
mod commands_ui;
mod desktop;
mod keys;
mod online;
mod passthrough_ui;
mod scripts_ui;
mod soundboard;
mod tts_ui;
mod work;
mod settings;
mod tray;
mod util;
mod voice;

use std::time::Duration;

use slint::ComponentHandle;

slint::include_modules!();

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,zbus=warn,tracing=warn")).init();
    // Computers without working OpenGL (some VMs, remote desktops) can draw in software instead.
    let software = std::env::args().any(|a| a == "--software-render") || std::env::var_os("YAPPATONE_SOFTWARE_RENDER").is_some();
    if software && std::env::var_os("SLINT_BACKEND").is_none() {
        // SAFETY: set before any other thread exists.
        unsafe { std::env::set_var("SLINT_BACKEND", "winit-software") };
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info.to_string();
        if msg.contains("GL configuration") || msg.contains("OpenGL") {
            eprintln!("Yappatone couldn't use OpenGL here. Start it with --software-render (or set YAPPATONE_SOFTWARE_RENDER=1).");
        }
        default_hook(info);
    }));
    // One Yappatone at a time: a second start asks the first to show itself, then says so.
    let paths = settings::Paths::detect();
    let _ = paths.ensure();
    let _instance_lock = match single_instance(&paths) {
        Some(lock) => lock,
        None => {
            let dialog = AlreadyRunning::new()?;
            #[cfg(target_os = "linux")]
            let _ = slint::set_xdg_app_id(desktop::APP_ID);
            dialog.on_ok(|| {
                let _ = slint::quit_event_loop();
            });
            dialog.run()?;
            return Ok(());
        }
    };

    // Before hotkeys start: the desktop portal checks Yappatone's app id against this entry.
    if std::env::var_os("YAPPATONE_SNAPSHOT").is_none() {
        desktop::ensure_entry(paths.portable);
        // Not for test runs with their own data folder.
        if std::env::var_os("YAPPATONE_DATA").is_none()
            && let Err(e) = autostart::refresh()
        {
            log::warn!("couldn't update the login entry: {e:#}");
        }
    }
    let ui = AppWindow::new()?;
    // On Wayland the window's icon comes from the desktop entry with this id.
    #[cfg(target_os = "linux")]
    let _ = slint::set_xdg_app_id(desktop::APP_ID);
    let app = app::App::new(&ui);

    let timer = slint::Timer::default();
    {
        let app = app.clone();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(50), move || {
            if let Ok(mut a) = app.try_borrow_mut() {
                a.tick();
            }
        });
    }

    // `YAPPATONE_SNAPSHOT=out.png [YAPPATONE_PAGE=n]` renders the window to a PNG and quits
    // (used for the README screenshots and UI checks).
    let _snapshot_timer = std::env::var_os("YAPPATONE_SNAPSHOT").map(|out| {
        if let Some(page) = std::env::var("YAPPATONE_PAGE").ok().and_then(|p| p.parse().ok()) {
            ui.global::<AppState>().set_page(page);
        }
        // Screenshot staging: select the first sound / open it in the editor.
        if std::env::var_os("YAPPATONE_SNAPSHOT_SELECT").is_some() {
            app.borrow_mut().demo_select_first(std::env::var_os("YAPPATONE_SNAPSHOT_EDITOR").is_some());
        }
        if let Some(w) = std::env::var("YAPPATONE_SNAPSHOT_WIDTH").ok().and_then(|w| w.parse::<f32>().ok()) {
            ui.window().set_size(slint::LogicalSize::new(w, 720.0));
        }
        if std::env::var_os("YAPPATONE_SNAPSHOT_DESKTOP").is_some() {
            ui.global::<KeysState>().set_desktop(true);
        }
        if let Ok(msg) = std::env::var("YAPPATONE_SNAPSHOT_TOAST") {
            app.borrow_mut().toast(&msg, false);
        }
        if let Ok(text) = std::env::var("YAPPATONE_SNAPSHOT_TEXT") {
            ui.global::<SpeakState>().set_text(text.into());
        }
        let weak = ui.as_weak();
        let t = slint::Timer::default();
        t.start(slint::TimerMode::SingleShot, Duration::from_millis(1500), move || {
            if let Some(ui) = weak.upgrade()
                && let Err(e) = save_snapshot(&ui, std::path::Path::new(&out)) {
                    log::error!("snapshot: {e:#}");
                }
            let _ = slint::quit_event_loop();
        });
        t
    });

    // Ctrl+C / kill: leave the event loop normally so the virtual devices are removed.
    if let Err(e) = ctrlc::set_handler(|| {
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    }) {
        log::warn!("couldn't install the exit handler: {e}");
    }

    // Started at login: go straight to the tray (or open minimized if there's no tray).
    let start_hidden = std::env::args().any(|a| a == autostart::MINIMIZED_FLAG);
    if !start_hidden {
        ui.show()?;
    }
    {
        let app = app.clone();
        let weak = ui.as_weak();
        // The tray needs a running event loop (Windows, macOS), so create it from the loop.
        slint::Timer::single_shot(Duration::ZERO, move || {
            let has_tray = app.borrow_mut().start_tray();
            if start_hidden
                && !has_tray
                && let Some(ui) = weak.upgrade()
            {
                let _ = ui.show();
                ui.window().set_minimized(true);
            }
        });
    }
    {
        let app = app.clone();
        ui.window().on_close_requested(move || {
            // Hiding keeps the app (and the audio) running; closing without a tray quits.
            if app.try_borrow_mut().map(|mut a| a.close_requested()).is_err() {
                let _ = slint::quit_event_loop();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    slint::run_event_loop_until_quit()?;
    app.borrow_mut().shutdown();
    Ok(())
}

fn save_snapshot(ui: &AppWindow, path: &std::path::Path) -> anyhow::Result<()> {
    let buf = ui.window().take_snapshot()?;
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, buf.width(), buf.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(buf.as_bytes())?;
    log::info!("saved snapshot to {}", path.display());
    Ok(())
}

/// Take the instance lock, or ask the running Yappatone to show its window and return `None`.
fn single_instance(paths: &settings::Paths) -> Option<std::fs::File> {
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(paths.lock_file()).ok()?;
    match lock.try_lock() {
        Ok(()) => Some(lock),
        Err(std::fs::TryLockError::WouldBlock) => {
            let _ = std::fs::write(paths.show_request_file(), b"");
            None
        }
        // Locking isn't supported here (some network filesystems): don't block starting.
        Err(std::fs::TryLockError::Error(e)) => {
            log::warn!("couldn't check for another Yappatone: {e}");
            Some(lock)
        }
    }
}
