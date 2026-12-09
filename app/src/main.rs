//! Yappatone: a voice changer, soundboard, text-to-speech and voice-command app.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod audio;
mod autostart;
mod commands_ui;
mod online;
mod passthrough_ui;
mod scripts_ui;
mod soundboard;
mod tts_ui;
mod work;
mod settings;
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
    let ui = AppWindow::new()?;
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

    // Started at login: open minimized.
    let _minimize_timer = std::env::args().any(|a| a == autostart::MINIMIZED_FLAG).then(|| {
        let weak = ui.as_weak();
        let t = slint::Timer::default();
        t.start(slint::TimerMode::SingleShot, Duration::from_millis(100), move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_minimized(true);
            }
        });
        t
    });

    ui.run()?;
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
