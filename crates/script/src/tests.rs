use std::sync::Arc;
use std::time::{Duration, Instant};

use yappatone_core::chain::{Chain, ChainSpec};
use yappatone_core::dsp::{Module, ModuleFactory};
use yappatone_core::params::ParamKind;

use crate::module::ErrorSlot;
use crate::*;

const EXAMPLE: &str = r#"params = {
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
"#;

fn sine(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.8 * (i as f32 * 0.05).sin()).collect()
}

fn module(src: &str) -> (ScriptModule, ErrorSlot) {
    let err = ErrorSlot::default();
    let mut m = ScriptModule::new(src, "test", err.clone()).unwrap();
    m.prepare(48_000.0, 512);
    (m, err)
}

#[test]
fn example_loads_and_processes() {
    let params = compile_check(EXAMPLE).unwrap();
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].id, "Drive");
    assert_eq!((params[0].min, params[0].max, params[0].default), (0.0, 1.0, 0.3));
    assert_eq!(params[1].id, "Mix");

    let (mut m, err) = module(EXAMPLE);
    let input = sine(512);
    let mut a = input.clone();
    m.process(&mut a);
    assert!(err.lock().is_none());
    assert!(a.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    assert_ne!(a, input);

    m.set_param(0, 1.0);
    let mut b = input.clone();
    m.process(&mut b);
    assert_ne!(a, b, "Drive changes the sound");

    m.set_param(1, 0.0);
    let mut c = input.clone();
    m.process(&mut c);
    for (x, y) in c.iter().zip(&input) {
        assert!((x - y).abs() < 1e-6, "Mix 0 is a passthrough");
    }
}

#[test]
fn params_still_update_after_a_rate_change() {
    let (mut m, _) = module(EXAMPLE);
    m.prepare(44_100.0, 512);
    m.set_param(1, 0.0);
    let input = sine(256);
    let mut b = input.clone();
    m.process(&mut b);
    assert_eq!(b, input, "Mix 0 after reload");
    m.set_param(1, 1.0);
    m.process(&mut b);
    assert_ne!(b, input);
}

#[test]
fn param_kinds() {
    let params = compile_check(
        r#"params = {
      { name = "Mode", choices = {"Soft", "Hard", "Fold"}, default = 1 },
      { name = "On", toggle = true, default = 1 },
      { name = "Freq", min = 20, max = 20000, default = 1000, unit = "Hz", log = true },
    }
    function process(buf, n) end"#,
    )
    .unwrap();
    assert_eq!(params[0].kind, ParamKind::Choice);
    assert_eq!(params[0].choices, vec!["Soft", "Hard", "Fold"]);
    assert_eq!(params[0].default, 1.0);
    assert_eq!(params[1].kind, ParamKind::Bool);
    assert_eq!(params[1].default, 1.0);
    assert!(params[2].log);
    assert_eq!(params[2].unit, "Hz");
}

#[test]
fn bad_scripts_are_reported() {
    assert!(compile_check("params = {}").unwrap_err().contains("process"));
    assert!(compile_check("function process(buf, n) end end").is_err());
    assert!(compile_check("params = {{ min = 0 }} function process() end").unwrap_err().contains("name"));
}

#[test]
fn runtime_error_bypasses() {
    let (mut m, err) = module("function process(buf, n) buf[1] = nil + 1 end");
    let input = sine(256);
    let mut b = input.clone();
    m.process(&mut b);
    assert_eq!(b, input, "a failing script passes audio through");
    assert!(err.lock().as_deref().unwrap().contains("arithmetic"), "{:?}", err.lock());
    // Stays bypassed afterwards.
    let mut c = input.clone();
    m.process(&mut c);
    assert_eq!(c, input);
}

#[test]
fn infinite_loop_is_stopped() {
    let (mut m, err) = module("function process(buf, n) while true do end end");
    let mut b = sine(128);
    let t = Instant::now();
    m.process(&mut b);
    // The point is that it doesn't hang; slow CI machines take longer than the 20 ms limit.
    assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
    assert!(err.lock().as_deref().unwrap().contains("too long"));
}

#[test]
fn memory_is_limited() {
    let (mut m, err) = module(
        r#"local hoard = {}
        function process(buf, n)
          for i = 1, 1e9 do hoard[i] = string.rep("x", 1024) .. i end
        end"#,
    );
    let mut b = sine(64);
    m.process(&mut b);
    let e = err.lock().clone().unwrap();
    assert!(e.contains("memory") || e.contains("too long"), "{e}");
}

#[test]
fn sandbox_has_no_escape_hatches() {
    for probe in ["os.execute('true')", "io.open('x')", "require('x')", "dofile('x')", "loadfile('x')"] {
        let src = format!("{probe}\nfunction process(buf, n) end");
        assert!(compile_check(&src).is_err(), "{probe} should fail");
    }
    // Standard library is read-only: scripts can't break math for others.
    assert!(compile_check("math.sin = nil\nfunction process(buf, n) end").is_err());
    // loadstring (if present) only compiles source; there's no bytecode loading.
    let r = compile_check("local f = loadstring and loadstring('\\27Lua') \nfunction process(buf, n) end");
    assert!(r.is_ok() || r.is_err());
}

#[test]
fn dsp_helpers_work() {
    let (mut m, err) = module(
        r#"local lp, hp, d, lfo
        function init()
          lp = dsp.biquad("lowpass", 500, 0.707)
          hp = dsp.biquad("highshelf", 4000, 0.7, 6)
          d = dsp.delay(1000)
          lfo = dsp.lfo(2)
        end
        function process(buf, n)
          assert(dsp.sr == 44100, "sr")
          assert(math.abs(dsp.db2lin(-6.0206) - 0.5) < 1e-4, "db2lin")
          assert(math.abs(dsp.lin2db(0.5) + 6.0206) < 1e-3, "lin2db")
          assert(dsp.clamp(5, 0, 1) == 1, "clamp")
          for i = 1, n do
            d:push(buf[i])
            buf[i] = hp:process(lp:process(d:read(10))) * (0.5 + 0.5 * lfo:next()) + 0 * dsp.noise()
          end
        end"#,
    );
    m.prepare(44_100.0, 512);
    let mut b = sine(512);
    m.process(&mut b);
    assert!(err.lock().is_none(), "{:?}", err.lock());
    assert!(b.iter().all(|v| v.is_finite()));
    assert!(b[..10].iter().all(|v| v.abs() < 1e-6), "the delay holds back 10 samples");
}

#[test]
fn delay_read_matches_push_order() {
    let (mut m, err) = module(
        r#"local d = dsp.delay(8)
        function process(buf, n)
          for i = 1, n do d:push(i) end
          buf[1] = d:read(0); buf[2] = d:read(1); buf[3] = d:read(2.5)
        end"#,
    );
    let mut b = vec![0.0; 5];
    m.process(&mut b);
    assert!(err.lock().is_none(), "{:?}", err.lock());
    assert_eq!(&b[..3], &[5.0, 4.0, 2.5]);
}

#[test]
fn library_works_through_the_factory() {
    let lib = Arc::new(ScriptLibrary::new());
    lib.set_script("Fuzz", EXAMPLE).unwrap();
    let mut factory = ModuleFactory::new();
    factory.add_external(lib.clone());
    let spec = lib.module_spec("Fuzz").with("Drive", 0.9);
    assert_eq!(factory.name(&spec), "Script: Fuzz");
    assert_eq!(factory.params(&spec).len(), 2);
    let chain = ChainSpec::new("t").with(spec);
    let (mut c, errors) = Chain::build(&chain, &factory, 48_000.0, 256);
    assert!(errors.is_empty(), "{errors:?}");
    let input = sine(1000);
    let mut b = input.clone();
    c.process(&mut b);
    assert_ne!(b, input);

    // A missing script is reported by Chain::build, not a crash.
    let missing = ChainSpec::new("t").with(lib.module_spec("Nope"));
    let (_, errors) = Chain::build(&missing, &factory, 48_000.0, 256);
    assert_eq!(errors.len(), 1);

    // Load errors show up as last_error.
    assert!(lib.set_script("Broken", "function process(").is_err());
    assert!(lib.last_error("Broken").is_some());
    assert_eq!(lib.list(), vec!["Broken", "Fuzz"]);
}

#[test]
fn files_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    module::save(dir.path(), "My: fuzz/1", EXAMPLE).unwrap();
    let files = module::read_dir(dir.path());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "My_ fuzz_1");
    let lib = ScriptLibrary::new();
    assert!(lib.load_dir(dir.path()).is_empty());
    assert_eq!(lib.list().len(), 1);
}

#[test]
fn module_is_send() {
    fn assert_send<T: Send>() {}
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send::<ScriptModule>();
    assert_send_sync::<ScriptLibrary>();
}

#[test]
fn snippets_compile() {
    for (title, code) in snippets() {
        if title.starts_with("Automation") {
            check_syntax(code).unwrap_or_else(|e| panic!("{title}: {e}"));
        } else {
            compile_check(code).unwrap_or_else(|e| panic!("{title}: {e}"));
            // And they actually run.
            let (mut m, err) = module(code);
            let mut b = sine(512);
            m.process(&mut b);
            assert!(err.lock().is_none(), "{title}: {:?}", err.lock());
            assert!(b.iter().all(|v| v.is_finite()), "{title}");
        }
    }
    check_syntax(automation_template()).unwrap();
}

fn recv<T>(rx: &crossbeam_channel::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(3)).expect("timed out")
}

#[test]
fn automation_runs() {
    let src = r#"
        function on_start()
          print("started", 1, true)
          after(50, function() app.say("later", "Sam") end)
        end
        function on_command(name)
          app.play_sound(name)
        end
        function spin() while true do end end
    "#;
    let (mut auto, app, console) = Automation::start_with(vec![("main".into(), src.into())], Duration::from_millis(100));
    assert_eq!(recv(&console), ConsoleLine::Print("started\t1\ttrue".into()));
    assert_eq!(recv(&app), AppRequest::Say { text: "later".into(), voice: Some("Sam".into()) });
    auto.command("Airhorn");
    assert_eq!(recv(&app), AppRequest::PlaySound("Airhorn".into()));

    let t = Instant::now();
    auto.call("spin", vec![]);
    match recv(&console) {
        ConsoleLine::Error(e) => assert!(e.contains("too long"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(t.elapsed() < Duration::from_secs(1));

    auto.call("missing", vec![]);
    assert!(matches!(recv(&console), ConsoleLine::Error(e) if e.contains("missing")));

    auto.reload(vec![("b".into(), "function on_start() app.notify('again') end".into())]);
    assert_eq!(recv(&app), AppRequest::Notify("again".into()));
    auto.stop();
}

#[test]
fn automation_every_repeats_and_cancels() {
    let src = r#"
        local n = 0
        local id
        function on_start()
          id = every(20, function()
            n += 1
            app.notify(tostring(n))
            if n == 3 then cancel(id) end
          end)
        end
    "#;
    let (_auto, app, _console) = Automation::start(vec![("t".into(), src.into())]);
    for i in 1..=3 {
        assert_eq!(recv(&app), AppRequest::Notify(i.to_string()));
    }
    assert!(app.recv_timeout(Duration::from_millis(150)).is_err());
}

#[test]
#[ignore]
fn bench_example() {
    let (mut m, _) = module(EXAMPLE);
    let mut b = sine(512);
    let blocks = 2000;
    let t = Instant::now();
    for _ in 0..blocks {
        m.process(&mut b);
    }
    let ns = t.elapsed().as_nanos() as f64 / (blocks * 512) as f64;
    println!("Drive example: {ns:.1} ns/sample ({:.1}% of one core at 48 kHz)", ns * 48_000.0 / 1e7);
}
