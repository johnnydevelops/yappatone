//! Voice commands, global hotkeys and simulated input for Yappatone.
//!
//! * [`model`]: profiles of commands, their phrases, hotkeys and actions.
//! * [`phrases`]: the phrase grammar and matching what was heard to a command.
//! * [`recognizer`]: offline speech recognition with Vosk, loaded at runtime.
//! * [`hotkeys`]: global hotkeys (global-hotkey, the XDG portal, or evdev on Linux).
//! * [`input`]: pressing keys, typing and clicking for "press keys" actions.
//! * [`runner`]: runs a command's actions in order.

pub mod download;
pub mod hotkeys;
pub mod input;
pub mod keys;
pub mod model;
pub mod phrases;
pub mod recognizer;
pub mod runner;

pub use model::{Action, Command, CommandSet, Hotkey, Modifiers, MouseButton, Profile};
pub use phrases::{MatchOptions, Matcher};
