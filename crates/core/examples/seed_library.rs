//! Dev helper: import audio files into a sound library folder.
//! `cargo run -p yappatone-core --example seed_library -- <library dir> <tab> <files…>`
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("library dir"));
    let tab = args.next().expect("tab");
    let mut lib = yappatone_core::sounds::library::Library::open(&dir);
    for f in args {
        let (e, _) = lib.import(std::path::Path::new(&f), &tab, 48_000)?;
        println!("added {} ({:.1} s)", e.name, e.duration);
    }
    lib.save()
}
