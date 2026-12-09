# Text to speech

The **Speak** page talks through your virtual mic (and your headphones, if *To me* is on). Pick an engine with the keys at the top, then a voice.

## Engines

### Google
Works out of the box with an internet connection. The "voices" are languages; *Accent* picks the regional Google domain (for example `co.uk` for a British accent) and *Slow* speaks slowly. Long text is sent in short pieces and joined back together.

### SAPI4 (Microsoft Sam & co.)
The late-90s Windows voices: Sam, Mike, Mary and their variants (in a hall, on the phone, whispering, RoboSoft…) and the ten L&H TruVoice voices. Yappatone uses [OpenSAPI4](https://github.com/phyce/OpenSAPI4), an open-source re-creation of these engines that runs natively on Linux, Windows and macOS.

Pick SAPI4 and press *Set it up for me* (or just *Speak*): Yappatone downloads the latest OpenSAPI4 release for your system, checks it against the release's checksums, and unpacks it into its data folder. The voice data comes with OpenSAPI4's release; Yappatone itself doesn't contain it. To use a copy you already have, set *OpenSAPI4 program* (and, if the voices aren't next to it, *OpenSAPI4 voices*) in **Setup**. Pitch and speed use each voice's own range, and the SAPI4 text tags work: `\Pit=150\`, `\Spd=200\`, `\Pau=500\`, `\Chr="Whisper"\` and so on.

### eSpeak NG
Robotic, fast, and speaks dozens of languages. If `espeak-ng` is installed on your system, Yappatone uses it. Otherwise *Set it up for me* downloads it: on Linux and macOS it comes with Piper's download, on Windows Yappatone unpacks the official installer into its own folder (nothing is installed system-wide).

### Piper
Natural-sounding neural voices that run offline. *Set it up for me* downloads Piper and an English voice (about 90 MB). *Get another voice* lists the whole [piper-voices](https://huggingface.co/rhasspy/piper-voices) catalog, over a hundred voices in many languages; each download is checked against the catalog's checksums. You can also put `.onnx` + `.onnx.json` voices into the *Piper voices* folder yourself.

### System voices (Windows, macOS)
The voices that come with your system: Windows' SAPI5 voices, and macOS' `say` voices.

## Tips

- Ctrl+Enter speaks the text box.
- Everything said stays in *Said recently*: click a line to say it again, or save it as a soundboard sound.
- Voice commands and scripts can speak too, with the *Say* action or `app.say("…")`.
