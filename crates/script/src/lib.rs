//! Luau scripting for Yappatone.
//!
//! * [`module`]: effect modules that run in the voice chain (`params` + `process(buf, n)`).
//! * [`automation`]: scripts that react to commands, hotkeys and timers and drive the app.
//!
//! Every VM is sandboxed (no files, processes or network), has a memory limit, and a call
//! that runs too long is stopped, so a broken script can't hang the audio or the app.

pub mod automation;
pub mod module;
pub mod snippets;
mod vm;

pub use automation::{AppRequest, Automation, ConsoleLine};
pub use module::{SCRIPT_KIND, ScriptLibrary, ScriptModule, compile_check};
pub use snippets::{automation_template, module_template, snippets};
pub use vm::check_syntax;

#[cfg(test)]
mod tests;
