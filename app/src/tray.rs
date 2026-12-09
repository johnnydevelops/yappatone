//! The tray icon: quick switches, and a way back to the window when it's closed to the tray.

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// What the user picked in the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    ToggleMic,
    ToggleFx,
    ToggleHear,
    StopSounds,
    Quit,
}

pub struct Tray {
    _icon: TrayIcon,
    show: MenuItem,
    mic: CheckMenuItem,
    fx: CheckMenuItem,
    hear: CheckMenuItem,
    stop: MenuItem,
    quit: MenuItem,
}

/// A 32×32 icon: the display's teal waveform on an ink-blue rounded square.
fn icon_rgba() -> (Vec<u8>, u32) {
    const N: u32 = 32;
    let mut px = vec![0u8; (N * N * 4) as usize];
    let bars = [(6, 8), (11, 16), (16, 24), (21, 14), (26, 6)];
    for y in 0..N {
        for x in 0..N {
            let i = ((y * N + x) * 4) as usize;
            // Rounded square (radius 7).
            let (cx, cy) = (x.min(N - 1 - x), y.min(N - 1 - y));
            let inside = cx >= 7 || cy >= 7 || {
                let (dx, dy) = (7.0 - cx as f32 - 0.5, 7.0 - cy as f32 - 0.5);
                dx * dx + dy * dy <= 49.0
            };
            if !inside {
                continue;
            }
            let bar = bars.iter().any(|&(bx, h)| x as i32 >= bx - 1 && x as i32 <= bx + 1 && (y as i32 - 16).abs() * 2 <= h);
            let c: [u8; 3] = if bar { [0x5c, 0xf0, 0xcf] } else { [0x1b, 0x23, 0x40] };
            px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    (px, N)
}

impl Tray {
    /// Create the tray icon. Fails when the desktop has no tray (e.g. GNOME without the
    /// AppIndicator extension); then the app just quits when its window closes.
    pub fn new() -> anyhow::Result<Self> {
        let (rgba, size) = icon_rgba();
        let show = MenuItem::new("Show Yappatone", true, None);
        let mic = CheckMenuItem::new("Mic", true, true, None);
        let fx = CheckMenuItem::new("Voice FX", true, true, None);
        let hear = CheckMenuItem::new("Hear myself", true, false, None);
        let stop = MenuItem::new("Stop sounds", true, None);
        let quit = MenuItem::new("Quit Yappatone", true, None);
        let menu = Menu::new();
        menu.append_items(&[&show, &PredefinedMenuItem::separator(), &mic, &fx, &hear, &stop, &PredefinedMenuItem::separator(), &quit])?;
        let icon = TrayIconBuilder::new()
            .with_id("yappatone")
            .with_tooltip("Yappatone")
            .with_title("Yappatone")
            .with_icon(Icon::from_rgba(rgba, size, size)?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self { _icon: icon, show, mic, fx, hear, stop, quit })
    }

    /// Keep the switches in the menu in step with the app.
    pub fn sync(&self, mic: bool, fx: bool, hear: bool) {
        for (item, on) in [(&self.mic, mic), (&self.fx, fx), (&self.hear, hear)] {
            if item.is_checked() != on {
                item.set_checked(on);
            }
        }
    }

    /// Menu picks and icon clicks since the last call.
    pub fn actions(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = ev.id();
            let action = if id == self.show.id() {
                TrayAction::Show
            } else if id == self.mic.id() {
                TrayAction::ToggleMic
            } else if id == self.fx.id() {
                TrayAction::ToggleFx
            } else if id == self.hear.id() {
                TrayAction::ToggleHear
            } else if id == self.stop.id() {
                TrayAction::StopSounds
            } else if id == self.quit.id() {
                TrayAction::Quit
            } else {
                continue;
            };
            out.push(action);
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } | TrayIconEvent::DoubleClick { .. } => {
                    out.push(TrayAction::Show)
                }
                _ => {}
            }
        }
        out
    }
}
