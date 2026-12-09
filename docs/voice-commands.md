# Voice commands and hotkeys

A **command** has phrases you can say, an optional hotkey, and a list of actions. Saying a phrase or pressing the hotkey runs the actions in order.

## Getting started

1. Open **Commands** and press **Get speech recognition**. It downloads [Vosk](https://alphacephei.com/vosk/), an offline speech recognition engine, and a small English model (about 60 MB) into Yappatone's data folder. Nothing you say leaves your computer.
2. Turn **Listening** on.
3. Try the example commands, or make your own with **New**.

## Phrases

Write one phrase per line. Two shortcuts let one line cover many ways of saying something:

- `[optional words]` may be said or left out: `play [the] airhorn`
- `(this|that)` means one of the choices: `(switch to|use) demon voice`

They nest: `(switch|change) to [the] (demon|evil) voice`. Yappatone only listens for your phrases, which makes recognition accurate, and it allows a few extra words around them ("please play the airhorn now").

## Listening modes

- **All the time**: any phrase works whenever you say it.
- **While holding a key**: commands are only heard while you hold the key you choose.
- **After a wake word**: start with the wake word, for example "computer, play airhorn".

## Actions

| Action | What it does |
|---|---|
| Play sound / Stop sound / Stop all sounds | Soundboard sounds, by name |
| Switch voice | Change to a voice by name |
| Voice FX, Mic, Hear myself, Private mode | Switch these on, off, or toggle them |
| Say | Speak text with the current text-to-speech voice |
| Press keys | A combination such as `ctrl+shift+m` |
| Hold key down / Release key | For keys a game needs held, e.g. `w` |
| Type text | Types the text as if from the keyboard |
| Mouse click | Left, right or middle |
| Wait | Pause, in milliseconds |
| Start program | A program and its arguments (no shell is involved) |
| Run script function | Calls a function in your automation scripts |
| Set volume | A mixer level in dB: `input`, `voice`, `sfx_mic`, `sfx_me`, `sidetone`, `monitor` |
| Show message | Shows text in the display |

**Hold** mode runs one list of actions when the hotkey goes down and another when it comes back up, for push-to-do-something commands.

## Profiles

Commands live in profiles that you can switch on and off, for example one per game. Two profiles are made for you: **Sounds** (the *Say to play* words of your soundboard sounds) and **Voice hotkeys** (the hotkeys you give voices on the Voice page).

## Global hotkeys

Hotkeys work while other apps have focus.

- **Windows and macOS**: they just work.
- **Linux**: add yourself to the `input` group. It's the best way on every desktop. Yappatone then reads the keyboards directly: keys work on any desktop, keypad keys are told apart from the number row, and no confirmation dialogs appear. Some distributions add you to the group already.

  ```sh
  sudo usermod -aG input $USER   # then log out and back in
  ```

  Without it, hotkeys still work on X11. On Wayland, Yappatone asks the desktop for them instead: KDE Plasma and GNOME 48+ show a dialog to confirm them, and other desktops can't do global hotkeys.

## Pressing keys on Wayland

Wayland doesn't let apps press keys for you, so Yappatone uses a virtual keyboard through `/dev/uinput`. Allow it once:

```sh
echo 'KERNEL=="uinput", GROUP="input", MODE="0660"' | sudo tee /etc/udev/rules.d/60-yappatone-uinput.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
sudo usermod -aG input $USER   # if you aren't in the input group yet
```

Typing text this way follows a US keyboard layout, so some punctuation may come out differently on other layouts.
