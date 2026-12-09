# Scripting

Scripts are written in [Luau](https://luau.org), a fast, friendly version of Lua. They run in a sandbox: they can't read your files or start programs.

## Effects

An effect script describes its controls in `params` and changes audio in `process`:

```lua
params = {
  { name = "Drive", min = 0, max = 1, default = 0.3 },
  { name = "Mix", min = 0, max = 1, default = 1 },
}

function process(buf, n)
  local g = 1 + p.Drive * 30
  local norm = dsp.tanh(g)
  for i = 1, n do
    local x = buf[i]
    buf[i] = dsp.mix(x, dsp.tanh(x * g) / norm, p.Mix)
  end
end
```

- `buf` holds `n` mono samples between -1 and 1, numbered from 1. Change them in place.
- Each entry of `params` becomes a control on the effect's panel. Read its value as `p.<name>`. Entries take `name`, `min`, `max` and `default`, plus optionally `unit`, `log = true` for frequencies, `toggle = true` for an on/off switch, or `choices = { "A", "B" }` for a menu whose value is the chosen index, counted from 0.
- Optional: `init()` runs once the sample rate is known, `reset()` clears your state, and a global `latency` (in samples) reports delay you add.

Press **Apply** (or switch on **Live**) to load it, then **Use in voice** to add it to the voice you're editing. Effect scripts also appear in every voice's *Add effect* menu as "Script: name".

### The `dsp` library

| | |
|---|---|
| `dsp.sr` | Sample rate |
| `dsp.tanh(x)`, `dsp.clamp(x, lo, hi)`, `dsp.mix(a, b, t)` | Soft clipping, limits, crossfade |
| `dsp.db2lin(db)`, `dsp.lin2db(x)` | Decibels ↔ gain |
| `dsp.noise()` | White noise, -1..1 |
| `dsp.biquad(kind, freq, q, gain_db)` | A filter: `"lowpass"`, `"highpass"`, `"bandpass"`, `"peak"`, `"lowshelf"`, `"highshelf"`, `"notch"`. Use `f:process(x)`, `f:set(freq, q, gain)`, `f:reset()` |
| `dsp.delay(max_samples)` | A delay line: `d:push(x)`, `d:read(samples_ago)`, `d:clear()` |
| `dsp.lfo(rate_hz)` | A sine oscillator: `l:next()`, `l:set(rate)` |

Create filters, delays and oscillators in `init()` or at the top of the script, not inside `process`. Creating tables while processing makes the garbage collector run on the audio thread.

### Safety nets

A `process` call that takes longer than 20 ms is stopped, and so is a script that uses more than 64 MB. After an error the effect passes audio through unchanged and the error shows in the console. Fix the script and apply it again.

## Automation

Automation scripts run in the background and react to things:

```lua
function on_start()
  print("Ready")
end

-- A command's "Run script function" action calls a function by name:
function hype()
  app.play_sound("Airhorn")
  wait(400)
  app.say("Let's go!")
end

every(60000, function()
  app.notify("Drink some water")
end)
```

| | |
|---|---|
| `on_start()` | Runs when the script loads |
| `after(ms, fn)`, `every(ms, fn)` | Timers. Both return an id you can pass to `cancel(id)` |
| `wait(ms)` | Pause the script |
| `print(...)` | Write to the console |
| `app.play_sound(name)`, `app.stop_sounds()` | The soundboard |
| `app.say(text, [voice])` | Speak with text to speech |
| `app.set_voice(name)`, `app.set_fx(on)`, `app.set_mic(on)` | The voice changer |
| `app.press(keys)`, `app.type(text)` | Press keys (`"ctrl+shift+m"`) or type text |
| `app.notify(text)` | Show a message in the display |

A handler that runs longer than 2 seconds is stopped (time spent in `wait` doesn't count).
