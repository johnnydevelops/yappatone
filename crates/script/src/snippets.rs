//! Ready-made scripts for the editor's Insert menu.

/// The starting point for a new effect module.
pub fn module_template() -> &'static str {
    r#"-- An effect for the voice chain. `params` become controls; read them from `p`.
params = {
  { name = "Drive", min = 0, max = 1, default = 0.3 },
  { name = "Mix", min = 0, max = 1, default = 1 },
}

-- Called with a block of samples: change buf[1..n] in place.
function process(buf, n)
  local g = 1 + p.Drive * 30
  local norm = dsp.tanh(g)
  for i = 1, n do
    local x = buf[i]
    buf[i] = dsp.mix(x, dsp.tanh(x * g) / norm, p.Mix)
  end
end
"#
}

/// The starting point for a new automation script.
pub fn automation_template() -> &'static str {
    r#"-- Automation: react to voice commands, hotkeys and timers.
function on_start()
  print("Automation ready")
end

-- Called when a command with the "Run script" action fires.
function on_command(name)
  print("Command: " .. name)
end
"#
}

pub fn snippets() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Distortion module", module_template()),
        (
            "Tremolo module",
            r#"params = {
  { name = "Rate", min = 0.5, max = 20, default = 5, unit = "Hz", log = true },
  { name = "Depth", min = 0, max = 1, default = 0.6 },
}

local lfo

function init()
  lfo = dsp.lfo(p.Rate)
end

function process(buf, n)
  lfo:set(p.Rate)
  for i = 1, n do
    local gain = 1 - p.Depth * (0.5 + 0.5 * lfo:next())
    buf[i] = buf[i] * gain
  end
end
"#,
        ),
        (
            "Echo module",
            r#"params = {
  { name = "Time", min = 20, max = 1000, default = 250, unit = "ms" },
  { name = "Feedback", min = 0, max = 0.9, default = 0.4 },
  { name = "Mix", min = 0, max = 1, default = 0.35 },
}

local line = dsp.delay(48000 * 2)

function process(buf, n)
  local d = p.Time / 1000 * dsp.sr
  for i = 1, n do
    local x = buf[i]
    local echo = line:read(d)
    line:push(x + echo * p.Feedback)
    buf[i] = dsp.mix(x, echo, p.Mix)
  end
end

function reset()
  line:clear()
end
"#,
        ),
        (
            "Low-pass filter module",
            r#"params = {
  { name = "Cutoff", min = 100, max = 12000, default = 1500, unit = "Hz", log = true },
  { name = "Resonance", min = 0.3, max = 8, default = 0.7 },
}

local filter

function init()
  filter = dsp.biquad("lowpass", p.Cutoff, p.Resonance)
end

function process(buf, n)
  filter:set(p.Cutoff, p.Resonance)
  for i = 1, n do
    buf[i] = filter:process(buf[i])
  end
end

function reset()
  filter:reset()
end
"#,
        ),
        (
            "Bitcrusher module",
            r#"params = {
  { name = "Bits", min = 2, max = 16, default = 6 },
  { name = "Downsample", min = 1, max = 30, default = 4 },
}

local hold, count = 0, 0

function process(buf, n)
  local steps = 2 ^ math.floor(p.Bits)
  local every = math.floor(p.Downsample)
  for i = 1, n do
    if count <= 0 then
      hold = math.floor(buf[i] * steps + 0.5) / steps
      count = every
    end
    count -= 1
    buf[i] = hold
  end
end
"#,
        ),
        (
            "Automation: greet on start",
            r#"function on_start()
  app.notify("Scripts loaded")
  after(1000, function()
    app.say("Hello! Yappatone is ready.")
  end)
end
"#,
        ),
        (
            "Automation: command handler",
            r#"-- Give a voice command the action "Run script" with the function on_command,
-- and its name arrives here.
function on_command(name)
  if name == "hype" then
    app.play_sound("Airhorn")
    wait(400)
    app.say("Let's go!")
  elseif name == "stealth" then
    app.set_mic(false)
    app.notify("Mic muted")
  end
end
"#,
        ),
    ]
}
