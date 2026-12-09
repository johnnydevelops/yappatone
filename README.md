# Yappatone

Yappatone changes your voice, plays sounds and speech into your microphone, and runs commands when you say a phrase or press a key. Use it in Discord, OBS, games or any app that takes a mic.

It runs on **Linux** and **Windows**. macOS is on the way.

![The voice page: presets on the left, the effects of the selected voice on the right](docs/screenshots/voice.png)

## What it does

- **Voice changer.** Pick a voice (Chipmunk, Deep Demon, Robot, Radio, Cave…) or build your own from effects: pitch and formant, a drawable equalizer, distortion, ring modulator, chorus, echo, reverb and more. Record a few seconds of yourself and loop it through a voice to tune it without talking.
- **Noise suppression.** An RNNoise-based effect removes fans, keyboards and room noise from your mic. Put it in *Before every voice* to clean up every voice.
- **Soundboard.** Drop in mp3, wav, ogg or flac files, find sounds online, or add a whole folder as a tab that stays in sync with it. Give each one a colour, volume, speed, hotkey and the words that trigger it. Trim, fade, normalize or reverse sounds in the built-in editor, or open them in Audacity.
- **Save the last 30 seconds.** Something funny just happened? One click keeps it as a sound.
- **Text to speech.** Type and it speaks through your mic: Google voices, the classic Microsoft Sam family (SAPI4), eSpeak, Piper's natural neural voices, and your system's own voices. Yappatone downloads and sets up the voice programs for you.
- **Voice commands.** Say "switch to demon voice" or "play airhorn" and it happens. Commands can also press keys, type text, click, start programs, wait, and chain these together. Think VoiceAttack, but it also runs on Linux. Speech is recognised offline, on your computer.
- **App audio passthrough.** Send one or more apps' sound (music, a video, a game) through your mic, alongside your voice. On Windows this needs Windows 10 version 2004 or newer.
- **Listen to yourself.** Hear your voice with or without effects, or both at once (raw in one ear, effects in the other). Private mode lets you rehearse while the mic stays silent.
- **Scripts.** Write your own effects and automations in Luau, a friendly, fast version of Lua.

| Soundboard | Text to speech | Voice commands |
|---|---|---|
| ![Soundboard](docs/screenshots/sounds.png) | ![Text to speech](docs/screenshots/speak.png) | ![Voice commands](docs/screenshots/commands.png) |

## Install

Download the latest version from the [releases page](https://github.com/johnnydevelops/yappatone/releases).

**Windows**
- **Installer** (`…-setup.exe`): installs for your user, adds Yappatone to the Start menu, and can be uninstalled from Windows settings. Windows may warn you the first time because the program isn't signed yet. Choose *More info*, then *Run anyway*.
- **Portable** (`…-portable.zip`): unzip anywhere and run `yappatone.exe`. Settings and sounds stay in a `data` folder next to it, and nothing is added to the Start menu.

**Linux**
- **AppImage**: make it executable (`chmod +x yappatone-*.AppImage`) and run it. It adds itself to your app menu the first time it runs.
- **Portable** (`…-portable.tar.gz`): unpack anywhere and run `yappatone`. Settings and sounds stay in a `data` folder next to it.

You can also [build it yourself](#build-it-yourself).

## Set up your virtual mic

Other apps need a microphone to listen to, so Yappatone sends everything to a **virtual mic**.

**Linux:** nothing to do. Yappatone creates a microphone called **Yappatone Virtual Mic** when it starts. Pick it as your input device in Discord, OBS or your game. It works with PipeWire and PulseAudio, and it's removed again when Yappatone closes (unless you ask it to stay in **Setup**).

**Windows:** Windows can't add a microphone without a driver, so install a free virtual cable first:

1. Install [VB-CABLE](https://vb-audio.com/Cable/) and restart.
2. In Yappatone, open **Setup**. *Virtual mic output* should already show "CABLE Input".
3. In Discord, OBS or your game, choose **CABLE Output** as your microphone.

Any other virtual cable (VoiceMeeter, for example) works too: pick its input as Yappatone's virtual mic output.

**Hear yourself?** Use headphones. With speakers, your voice comes back into the mic and howls. Yappatone notices and switches *Hear me* off, but headphones avoid the problem entirely.

## A quick tour

**Voice.** Click a voice on the left and you sound like it. Each effect is a panel: drag a value sideways to change it, scroll for small steps, double-click to reset it. On the equalizer, double-click to add a band, drag it to shape the sound, scroll over it to make it wider or narrower, and right-click it to remove it. *Before every voice* and *After every voice* hold effects that always apply, such as a noise gate or a limiter.

**Sounds.** *Add folder* turns a folder into a tab: add or remove files in the folder and the tab follows. Yappatone never changes or deletes those files. Click a sound to play it, or right-click to select it and change its settings on the right. Show sounds as pads or as a list, and sort them by date added, name, length or colour. Ctrl+click selects several, so you can move, duplicate, export or delete them together. *Even out* makes every sound in a tab about equally loud without changing the files. *Online* searches Myinstants and Freesound (Freesound needs a free API key, which you paste in **Setup**).

**Speak.** Pick an engine and a voice, type, and press Ctrl+Enter. If the engine isn't set up yet, Yappatone downloads it first (press *Set it up for me*, or just press *Speak*). With Piper, *Get another voice* lists over a hundred voices in many languages. Everything you say is kept on the right, ready to say again or save as a sound.

**Commands.** Press *Get speech recognition* once: it downloads a small offline engine (about 60 MB). Then turn *Listening* on. Each command has phrases you can say, an optional hotkey, and actions. Phrases can cover many ways of saying something: `(switch to|use) [the] demon voice` matches "switch to demon voice", "use the demon voice" and more. Sounds' *Say to play* words and voices' hotkeys show up here too.

**Keys.** Give Yappatone's own actions a global key: stop all sounds, mic on/off, push to talk or push to mute, voice FX, next/previous voice, save the last 30 seconds, panic and more. If a key is already used by a sound, voice or command, the page says so.

**Mixer.** Set the level of every part of the mix. Under *App audio*, switch on any apps you want to pass through. On Linux the apps are moved onto Yappatone, so keep *To me* on to keep hearing them. On Windows they keep playing to your speakers as usual and a copy goes to the mic.

**Scripts.** Write an effect in a few lines and add it to any voice, or an automation that reacts to commands and timers. Use *Insert example* in the editor to get started. See [docs/scripting.md](docs/scripting.md).

## Voices that are downloaded for you

Some voices come from separate free programs. Yappatone downloads them from their projects the first time you use them, into its own data folder, and nothing is installed system-wide:

| Voices | Program | Download |
|---|---|---|
| Microsoft Sam, Mike, Mary and the TruVoice voices | [OpenSAPI4](https://github.com/phyce/OpenSAPI4), an open-source re-creation of the SAPI4 engines | about 15 MB, voices included |
| Natural neural voices | [Piper](https://github.com/rhasspy/piper) and a voice from [piper-voices](https://huggingface.co/rhasspy/piper-voices) | about 90 MB with one voice |
| eSpeak | [eSpeak NG](https://github.com/espeak-ng/espeak-ng) (Yappatone uses yours if it's installed) | comes with Piper on Linux and macOS, about 13 MB on Windows |

Prefer your own copies? Point Yappatone at them in **Setup**. Google voices need an internet connection. Everything else works offline, voice commands included.

More detail: [docs/tts.md](docs/tts.md).

## Troubleshooting

**Others can't hear me.** Check that you picked *Yappatone Virtual Mic* (Linux) or *CABLE Output* (Windows) as your microphone in Discord, OBS or your game, and that *Mic* is lit in Yappatone's top bar. *Mic* off mutes your voice everywhere, your own headphones included. *Private mode* keeps the virtual mic silent while you still hear yourself.

**My voice is delayed or crackles.** In **Setup**, try a different buffer size. Smaller means less delay, larger means fewer crackles. The pitch effect adds about 20 ms, or about 10 ms with its "Classic" character.

**Hotkeys don't work on Linux.** On KDE Plasma (and GNOME 48+), Yappatone's keys are set in the desktop's shortcut settings: open them from the Keys page. If your desktop has no global shortcuts, add yourself to the `input` group (`sudo usermod -aG input $USER`, then log out and back in) so Yappatone can read your keyboards directly. Without either, keys only work while Yappatone's window is active.

**Commands can't press keys on Wayland.** Pressing keys there needs access to `/dev/uinput`. See [docs/voice-commands.md](docs/voice-commands.md#pressing-keys-on-wayland) for the one-line fix.

**An app doesn't show up in App audio.** It's only listed while it's actually playing sound. Start something, then press refresh.

**The window doesn't open, or it says it couldn't use OpenGL.** Some virtual machines and remote-desktop sessions have no working OpenGL. Start Yappatone with `--software-render` (on Windows, use the *Yappatone (software rendering)* shortcut in the download).

## Build it yourself

You need [Rust](https://rustup.rs) (1.89 or newer).

**Linux** also needs a few development packages. On Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config clang libasound2-dev libpulse-dev libpipewire-0.3-dev \
  libxkbcommon-dev libfontconfig1-dev libx11-dev libxi-dev libxtst-dev libudev-dev pulseaudio-utils
```

Then:

```sh
git clone https://github.com/johnnydevelops/yappatone
cd yappatone
cargo run --release
```

The program ends up in `target/release/yappatone`. On Windows, `cargo build --release` gives you `yappatone.exe`.

To have Yappatone start (minimized) when you log in, switch on *Start Yappatone when I log in* in **Setup**.

Your settings, voices, sounds and scripts live in `~/.local/share/yappatone` on Linux and `%APPDATA%\Yappatone` on Windows, or in the `data` folder of a portable copy (a copy with an empty file called `portable` next to the program).

## For developers

The code is a Cargo workspace:

| Crate | What's in it |
|---|---|
| `crates/core` | The audio engine, effects, presets, sound library, virtual mic and passthrough |
| `crates/tts` | The text-to-speech engines |
| `crates/commands` | Command profiles, phrase matching, Vosk speech recognition, hotkeys, key presses |
| `crates/script` | Luau effects and automation |
| `app` | The Slint user interface |

`cargo test --workspace` runs the tests. Some need a network connection or an installed program, and are skipped unless you ask for them with `-- --ignored`.

## License

Yappatone is free software under the [GNU General Public License v3.0 or later](LICENSE). It builds on many open-source projects, listed in [THIRD_PARTY.md](THIRD_PARTY.md).
