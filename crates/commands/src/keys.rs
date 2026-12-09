//! Key names shared by hotkeys and input injection.
//!
//! Keys are identified by their W3C `KeyboardEvent.code` name ("KeyA", "Digit1", "F5",
//! "Space"…), which is layout-independent and what the `global-hotkey` crate uses. Each key
//! also has a short label for the UI and the X keysym name the desktop portal expects.

/// One known key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInfo {
    /// W3C code name, e.g. "KeyA".
    pub code: &'static str,
    /// Label shown to people, e.g. "A".
    pub label: &'static str,
    /// X keysym name used by the XDG GlobalShortcuts portal, e.g. "a".
    pub keysym: &'static str,
}

macro_rules! keys {
    ($( $code:literal, $label:literal, $sym:literal; )*) => {
        /// Every key Yappatone knows, in display order.
        pub static KEYS: &[KeyInfo] = &[ $( KeyInfo { code: $code, label: $label, keysym: $sym } ),* ];
    };
}

keys! {
    "KeyA","A","a"; "KeyB","B","b"; "KeyC","C","c"; "KeyD","D","d"; "KeyE","E","e"; "KeyF","F","f";
    "KeyG","G","g"; "KeyH","H","h"; "KeyI","I","i"; "KeyJ","J","j"; "KeyK","K","k"; "KeyL","L","l";
    "KeyM","M","m"; "KeyN","N","n"; "KeyO","O","o"; "KeyP","P","p"; "KeyQ","Q","q"; "KeyR","R","r";
    "KeyS","S","s"; "KeyT","T","t"; "KeyU","U","u"; "KeyV","V","v"; "KeyW","W","w"; "KeyX","X","x";
    "KeyY","Y","y"; "KeyZ","Z","z";
    "Digit0","0","0"; "Digit1","1","1"; "Digit2","2","2"; "Digit3","3","3"; "Digit4","4","4";
    "Digit5","5","5"; "Digit6","6","6"; "Digit7","7","7"; "Digit8","8","8"; "Digit9","9","9";
    "F1","F1","F1"; "F2","F2","F2"; "F3","F3","F3"; "F4","F4","F4"; "F5","F5","F5"; "F6","F6","F6";
    "F7","F7","F7"; "F8","F8","F8"; "F9","F9","F9"; "F10","F10","F10"; "F11","F11","F11"; "F12","F12","F12";
    "F13","F13","F13"; "F14","F14","F14"; "F15","F15","F15"; "F16","F16","F16"; "F17","F17","F17";
    "F18","F18","F18"; "F19","F19","F19"; "F20","F20","F20"; "F21","F21","F21"; "F22","F22","F22";
    "F23","F23","F23"; "F24","F24","F24";
    "Space","Space","space"; "Enter","Enter","Return"; "Tab","Tab","Tab"; "Escape","Esc","Escape";
    "Backspace","Backspace","BackSpace"; "Delete","Delete","Delete"; "Insert","Insert","Insert";
    "Home","Home","Home"; "End","End","End"; "PageUp","Page Up","Prior"; "PageDown","Page Down","Next";
    "ArrowUp","Up","Up"; "ArrowDown","Down","Down"; "ArrowLeft","Left","Left"; "ArrowRight","Right","Right";
    "Minus","-","minus"; "Equal","=","equal"; "BracketLeft","[","bracketleft"; "BracketRight","]","bracketright";
    "Backslash","\\","backslash"; "Semicolon",";","semicolon"; "Quote","'","apostrophe"; "Comma",",","comma";
    "Period",".","period"; "Slash","/","slash"; "Backquote","`","grave";
    "Numpad0","Num 0","KP_0"; "Numpad1","Num 1","KP_1"; "Numpad2","Num 2","KP_2"; "Numpad3","Num 3","KP_3";
    "Numpad4","Num 4","KP_4"; "Numpad5","Num 5","KP_5"; "Numpad6","Num 6","KP_6"; "Numpad7","Num 7","KP_7";
    "Numpad8","Num 8","KP_8"; "Numpad9","Num 9","KP_9"; "NumpadAdd","Num +","KP_Add";
    "NumpadSubtract","Num -","KP_Subtract"; "NumpadMultiply","Num *","KP_Multiply"; "NumpadDivide","Num /","KP_Divide";
    "NumpadEnter","Num Enter","KP_Enter"; "NumpadDecimal","Num .","KP_Decimal";
    "CapsLock","Caps Lock","Caps_Lock"; "PrintScreen","Print Screen","Print"; "ScrollLock","Scroll Lock","Scroll_Lock";
    "Pause","Pause","Pause";
    "MediaPlayPause","Play/Pause","XF86AudioPlay"; "MediaTrackNext","Next Track","XF86AudioNext";
    "MediaTrackPrevious","Previous Track","XF86AudioPrev"; "MediaStop","Stop","XF86AudioStop";
    "AudioVolumeUp","Volume Up","XF86AudioRaiseVolume"; "AudioVolumeDown","Volume Down","XF86AudioLowerVolume";
    "AudioVolumeMute","Mute","XF86AudioMute";
    "ControlLeft","Left Ctrl","Control_L"; "ControlRight","Right Ctrl","Control_R";
    "ShiftLeft","Left Shift","Shift_L"; "ShiftRight","Right Shift","Shift_R";
    "AltLeft","Left Alt","Alt_L"; "AltRight","Right Alt","Alt_R";
    "MetaLeft","Left Super","Super_L"; "MetaRight","Right Super","Super_R";
}

/// Extra spellings people type for keys.
const ALIASES: &[(&str, &str)] = &[
    ("return", "Enter"),
    ("esc", "Escape"),
    ("del", "Delete"),
    ("ins", "Insert"),
    ("pgup", "PageUp"),
    ("pgdn", "PageDown"),
    ("pagedown", "PageDown"),
    ("pageup", "PageUp"),
    ("up", "ArrowUp"),
    ("down", "ArrowDown"),
    ("left", "ArrowLeft"),
    ("right", "ArrowRight"),
    ("printscreen", "PrintScreen"),
    ("prtsc", "PrintScreen"),
    ("ctrl", "ControlLeft"),
    ("control", "ControlLeft"),
    ("shift", "ShiftLeft"),
    ("alt", "AltLeft"),
    ("super", "MetaLeft"),
    ("meta", "MetaLeft"),
    ("win", "MetaLeft"),
    ("cmd", "MetaLeft"),
    ("plus", "Equal"),
    ("grave", "Backquote"),
    ("tilde", "Backquote"),
    ("playpause", "MediaPlayPause"),
    ("volumeup", "AudioVolumeUp"),
    ("volumedown", "AudioVolumeDown"),
    ("mute", "AudioVolumeMute"),
];

/// Find a key by code ("KeyA"), label ("A", "Page Up") or alias ("esc"), ignoring case and spaces.
pub fn lookup(name: &str) -> Option<&'static KeyInfo> {
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace() && *c != '_').flat_map(char::to_lowercase).collect::<String>();
    let n = squash(name);
    if n.is_empty() {
        return None;
    }
    if let Some(k) = KEYS.iter().find(|k| squash(k.code) == n || squash(k.label) == n) {
        return Some(k);
    }
    ALIASES.iter().find(|(a, _)| *a == n).and_then(|(_, code)| by_code(code))
}

/// Find a key by its exact W3C code.
pub fn by_code(code: &str) -> Option<&'static KeyInfo> {
    KEYS.iter().find(|k| k.code == code)
}

/// Whether a code is a modifier key itself (Ctrl, Shift, Alt, Super).
pub fn is_modifier(code: &str) -> bool {
    matches!(
        code,
        "ControlLeft" | "ControlRight" | "ShiftLeft" | "ShiftRight" | "AltLeft" | "AltRight" | "MetaLeft" | "MetaRight"
    )
}

/// The ASCII character a key types on a US layout, and whether Shift is needed. Used to type
/// text through a virtual keyboard, which only knows key positions.
pub fn us_layout_key_for(c: char) -> Option<(&'static str, bool)> {
    const SHIFTED: &[(char, &str)] = &[
        ('!', "Digit1"), ('@', "Digit2"), ('#', "Digit3"), ('$', "Digit4"), ('%', "Digit5"),
        ('^', "Digit6"), ('&', "Digit7"), ('*', "Digit8"), ('(', "Digit9"), (')', "Digit0"),
        ('_', "Minus"), ('+', "Equal"), ('{', "BracketLeft"), ('}', "BracketRight"), ('|', "Backslash"),
        (':', "Semicolon"), ('"', "Quote"), ('<', "Comma"), ('>', "Period"), ('?', "Slash"), ('~', "Backquote"),
    ];
    const PLAIN: &[(char, &str)] = &[
        (' ', "Space"), ('\n', "Enter"), ('\t', "Tab"), ('-', "Minus"), ('=', "Equal"), ('[', "BracketLeft"),
        (']', "BracketRight"), ('\\', "Backslash"), (';', "Semicolon"), ('\'', "Quote"), (',', "Comma"),
        ('.', "Period"), ('/', "Slash"), ('`', "Backquote"),
    ];
    if c.is_ascii_lowercase() || c.is_ascii_digit() {
        let code = KEYS.iter().find(|k| k.keysym.len() == 1 && k.keysym.starts_with(c))?.code;
        return Some((code, false));
    }
    if c.is_ascii_uppercase() {
        return us_layout_key_for(c.to_ascii_lowercase()).map(|(k, _)| (k, true));
    }
    if let Some((_, code)) = PLAIN.iter().find(|(ch, _)| *ch == c) {
        return Some((code, false));
    }
    SHIFTED.iter().find(|(ch, _)| *ch == c).map(|(_, code)| (*code, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups() {
        assert_eq!(lookup("a").unwrap().code, "KeyA");
        assert_eq!(lookup("KeyA").unwrap().code, "KeyA");
        assert_eq!(lookup("f5").unwrap().code, "F5");
        assert_eq!(lookup("Page Up").unwrap().code, "PageUp");
        assert_eq!(lookup("esc").unwrap().code, "Escape");
        assert_eq!(lookup("7").unwrap().code, "Digit7");
        assert!(lookup("nonsense").is_none());
        assert!(lookup("").is_none());
    }

    #[test]
    fn us_layout() {
        assert_eq!(us_layout_key_for('a'), Some(("KeyA", false)));
        assert_eq!(us_layout_key_for('A'), Some(("KeyA", true)));
        assert_eq!(us_layout_key_for('!'), Some(("Digit1", true)));
        assert_eq!(us_layout_key_for(' '), Some(("Space", false)));
        assert_eq!(us_layout_key_for('é'), None);
    }
}
