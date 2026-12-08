//! Engine configuration from command-line arguments (`--key=value`, `--key value`, `--flag`) and
//! `GV_*` environment variables. On the web, URL query parameters arrive as arguments
//! (`?mode=nogpu&ticks=600` → `--mode=nogpu --ticks=600`, see `gv_platform::web`).
use gv_control::ControlConfig;
use std::{fmt, path::PathBuf};

/// How the engine runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    /// sokol_app window + GPU rendering + audio device (native and web).
    Windowed,
    /// No window; offscreen GPU rendering (screenshots) when available, else like `nogpu`.
    Headless,
    /// Pure simulation: no window, no GPU. Fastest; tests, CI and agents' logic work.
    #[serde(rename = "nogpu")]
    NoGpu,
}

impl RunMode {
    pub fn name(self) -> &'static str {
        match self {
            RunMode::Windowed => "windowed",
            RunMode::Headless => "headless",
            RunMode::NoGpu => "nogpu",
        }
    }
    fn parse(s: &str) -> Option<RunMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "windowed" | "window" => Some(RunMode::Windowed),
            "headless" => Some(RunMode::Headless),
            "nogpu" | "no-gpu" | "no_gpu" => Some(RunMode::NoGpu),
            _ => None,
        }
    }
}

/// Where audio goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    /// Open the audio device (sokol_audio). Falls back to `virtual` if it cannot start.
    Device,
    /// No device; voices advance on the real-time clock (silent).
    Virtual,
    /// No device and no clock: voices advance only through `audio.render_offline`.
    Off,
}

impl AudioMode {
    fn parse(s: &str) -> Option<AudioMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "device" | "on" | "true" | "1" => Some(AudioMode::Device),
            "virtual" => Some(AudioMode::Virtual),
            "off" | "false" | "0" | "none" => Some(AudioMode::Off),
            _ => None,
        }
    }
}

/// Everything `gv_engine::run` needs. `Default` = windowed, 1280×720, packages from `packages/`.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    /// Directories containing package folders (`--packages=a,b`; env `GV_PACKAGES`).
    pub package_roots: Vec<PathBuf>,
    /// Simulation RNG seed (`--seed`; env `GV_SEED`).
    pub seed: u64,
    /// `--mode=windowed|headless|nogpu` (env `GV_MODE`).
    pub mode: RunMode,
    /// `--ticks=N`: exit once the simulation reaches tick N. In headless/nogpu the ticks run as
    /// fast as possible; windowed runs them in real time.
    pub ticks: Option<u64>,
    /// `--print-hash`: print `{"tick":N,"hash":"…"}` on stdout at exit.
    pub print_hash: bool,
    /// `--scene=<asset path>`: loaded through `scene.load` once packages are mounted. Default:
    /// the topmost package's `[scenes] start`; `--scene=none` starts with an empty world.
    pub scene: Option<String>,
    /// `--mods=false`: don't run packages' `[scripts] main` mod scripts at boot (default true).
    pub mods: bool,
    /// `--bundle=<file|url>[,…]` (env `GV_BUNDLES`; repeatable): asset bundles imported once the
    /// packages are mounted, before mods and the start scene (docs/systems/bundles.md). A URL is
    /// downloaded (boot waits for it); `#sha256=<hex>` pins the content. One that cannot be read,
    /// downloaded or verified ends the run with `exit::LOADING`.
    pub bundles: Vec<String>,
    /// `--control[=<ws url>|auto]`, `--control-token=<t>`, `--control-name=<name>` (env
    /// `GV_CONTROL_URL` / `GV_CONTROL_TOKEN` / `GV_CONTROL_NAME`). A bare `--control` means
    /// `auto`; an explicit URL wins over `auto` whatever the order (the web shell resolves
    /// `?control=auto` into `--control=ws://…` arguments that precede the URL's own).
    pub control: ControlConfig,
    /// Window / offscreen size in pixels (`--width`, `--height`).
    pub width: u32,
    pub height: u32,
    /// `--screenshot=<file.png>`: render one frame at exit and save it (needs a GPU).
    pub screenshot: Option<PathBuf>,
    /// `--exit-after=<seconds>` of real time.
    pub exit_after: Option<f64>,
    /// `--timescale=<x>` (0..64).
    pub timescale: f64,
    /// `--paused`: start paused (agents step with `sim.step`).
    pub paused: bool,
    /// `--audio=device|virtual|off`; None = device when windowed, virtual otherwise.
    pub audio: Option<AudioMode>,
    /// `--title=<text>`.
    pub title: String,
    /// `--fullscreen`.
    pub fullscreen: bool,
    /// `--msaa=<1|2|4|8>` window sample count.
    pub msaa: u32,
    /// `--log=error|warn|info|debug|trace|off`: stderr echo level (env `GV_LOG`).
    pub log: Option<String>,
    /// `--hot-reload=on|off` (env `GV_HOT_RELOAD`): watch package files and reload edits. None =
    /// [`EngineConfig::hot_reload`]'s default (interactive native debug runs only).
    pub hot_reload: Option<bool>,
    /// The arguments this config was parsed from, with secrets redacted ([`redact_args`]): they
    /// are shown to every client (`engine.mode.args`: Lua, logs, agents).
    pub args: Vec<String>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            package_roots: vec![PathBuf::from("packages")],
            seed: 0,
            mode: RunMode::Windowed,
            ticks: None,
            print_hash: false,
            scene: None,
            mods: true,
            control: ControlConfig { url: None, token: None, client_name: default_client_name() },
            width: 1280,
            height: 720,
            screenshot: None,
            exit_after: None,
            timescale: 1.0,
            paused: false,
            audio: None,
            title: "gravivarg".into(),
            fullscreen: false,
            msaa: 4,
            log: None,
            hot_reload: None,
            bundles: Vec::new(),
            args: Vec::new(),
        }
    }
}

fn default_client_name() -> String {
    if cfg!(target_os = "emscripten") { "gravivarg-web".into() } else { "gravivarg-native".into() }
}

/// Bad arguments, or `--help` (then `help` is true and `message` is the usage text).
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigError {
    pub message: String,
    pub help: bool,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.help { f.write_str(&self.message) } else { write!(f, "{}\n(run with --help for all options)", self.message) }
    }
}
impl std::error::Error for ConfigError {}

struct Opt {
    name: &'static str,
    value: Option<&'static str>,
    doc: &'static str,
}

const OPTS: &[Opt] = &[
    Opt { name: "mode", value: Some("windowed|headless|nogpu"), doc: "run mode (default windowed; env GV_MODE)" },
    Opt { name: "ticks", value: Some("N"), doc: "exit when the simulation reaches tick N (fast in headless/nogpu)" },
    Opt { name: "print-hash", value: None, doc: "print {\"tick\":N,\"hash\":\"…\"} on stdout at exit" },
    Opt { name: "seed", value: Some("N"), doc: "simulation RNG seed (default 0; env GV_SEED)" },
    Opt {
        name: "scene",
        value: Some("PATH|none"),
        doc: "scene to load at boot (default: the package's [scenes] start; none = empty world)",
    },
    Opt { name: "mods", value: Some("true|false"), doc: "run packages' [scripts] main mod scripts at boot (default true)" },
    Opt { name: "packages", value: Some("DIR[,DIR…]"), doc: "package roots (default packages; env GV_PACKAGES)" },
    Opt {
        name: "bundle",
        value: Some("FILE|URL[,…]"),
        doc: "import asset bundles (.gvpk) at boot, before mods and the scene; URL#sha256=HEX pins one (repeatable; env GV_BUNDLES)",
    },
    Opt {
        name: "control",
        value: Some("URL|auto"),
        doc: "agent bridge websocket, e.g. ws://127.0.0.1:47800/engine; bare --control = auto (env GV_CONTROL_URL)",
    },
    Opt { name: "control-token", value: Some("TOKEN"), doc: "agent bridge token (env GV_CONTROL_TOKEN)" },
    Opt { name: "control-name", value: Some("NAME"), doc: "name shown to agents for this engine (env GV_CONTROL_NAME)" },
    Opt { name: "width", value: Some("PX"), doc: "window / offscreen width (default 1280)" },
    Opt { name: "height", value: Some("PX"), doc: "window / offscreen height (default 720)" },
    Opt { name: "screenshot", value: Some("FILE.png"), doc: "render one frame at exit and save it (needs a GPU)" },
    Opt { name: "exit-after", value: Some("SECONDS"), doc: "quit after this much real time" },
    Opt { name: "timescale", value: Some("X"), doc: "simulation speed multiplier (default 1)" },
    Opt { name: "paused", value: None, doc: "start paused (step with sim.step)" },
    Opt { name: "audio", value: Some("device|virtual|off"), doc: "audio output (default device when windowed, else virtual)" },
    Opt { name: "title", value: Some("TEXT"), doc: "window title" },
    Opt { name: "fullscreen", value: None, doc: "start fullscreen" },
    Opt { name: "msaa", value: Some("1|2|4|8"), doc: "window MSAA sample count (default 4)" },
    Opt { name: "log", value: Some("LEVEL|off"), doc: "stderr log echo: error|warn|info|debug|trace|off (env GV_LOG)" },
    Opt {
        name: "hot-reload",
        value: Some("on|off"),
        doc: "reload edited package files between ticks (default on only in interactive native debug runs; env GV_HOT_RELOAD)",
    },
    Opt { name: "help", value: None, doc: "this text" },
];

/// Usage text for `--help`.
pub fn usage() -> String {
    let mut s = String::from("gravivarg engine options (also as URL params on the web: ?mode=nogpu&ticks=600):\n");
    for o in OPTS {
        let flag = match o.value {
            Some(v) => format!("--{}={v}", o.name),
            None => format!("--{}", o.name),
        };
        s.push_str(&format!("  {flag:<34} {}\n", o.doc));
    }
    s
}

fn bad(msg: impl Into<String>) -> ConfigError {
    ConfigError { message: msg.into(), help: false }
}

/// What replaces a secret in [`redact_args`].
pub const REDACTED: &str = "<redacted>";

/// `args` with the bridge token replaced by [`REDACTED`]: `--control-token=T` and
/// `--control-token T` in any spelling the parser accepts (`--Control_Token`), and a `token=` in
/// the query of a `--control` URL (the transport accepts one there). `EngineCtl.args` keeps the
/// result, so `engine.mode` never shows the token to a Lua script, a log or an agent.
pub fn redact_args(args: &[String]) -> Vec<String> {
    let key_of = |a: &str| -> Option<String> {
        let body = a.trim().strip_prefix("--")?;
        Some(body.split('=').next().unwrap_or("").replace('_', "-").to_ascii_lowercase())
    };
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        let Some(key) = key_of(a) else {
            out.push(a.clone());
            continue;
        };
        let (name, value) = match a.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (a.clone(), None),
        };
        // `--k v`: the value is the next argument unless that is another option
        let next_value = || args.get(i).filter(|n| !n.starts_with("--")).cloned();
        match (key.as_str(), value) {
            ("control-token", Some(_)) => out.push(format!("{name}={REDACTED}")),
            ("control-token", None) => {
                out.push(a.clone());
                if next_value().is_some() {
                    out.push(REDACTED.to_string());
                    i += 1;
                }
            }
            ("control", Some(v)) => out.push(format!("{name}={}", redact_url_token(&v))),
            ("control", None) => {
                out.push(a.clone());
                if let Some(v) = next_value() {
                    out.push(redact_url_token(&v));
                    i += 1;
                }
            }
            _ => out.push(a.clone()),
        }
    }
    out
}

/// `ws://h:p/engine?x=1&token=T` → `ws://h:p/engine?x=1&token=<redacted>`.
fn redact_url_token(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else { return url.to_string() };
    let q: Vec<String> = query
        .split('&')
        .map(|kv| match kv.split_once('=') {
            Some((k, _)) if k.eq_ignore_ascii_case("token") => format!("{k}={REDACTED}"),
            _ => kv.to_string(),
        })
        .collect();
    format!("{base}?{}", q.join("&"))
}

fn num<T: std::str::FromStr>(key: &str, v: &str) -> Result<T, ConfigError> {
    v.trim().parse::<T>().map_err(|_| bad(format!("--{key}: '{v}' is not a valid number")))
}

impl EngineConfig {
    /// Parse arguments (without the program name), with `GV_*` environment variables as defaults.
    pub fn from_args(args: &[String]) -> Result<EngineConfig, ConfigError> {
        Self::from_args_and_env(args, &|k| std::env::var(k).ok())
    }

    /// Arguments of this process (`gv_platform::web::args`: argv + the page URL query on web).
    pub fn from_env() -> Result<EngineConfig, ConfigError> {
        Self::from_args(&gv_platform::web::args())
    }

    /// [`EngineConfig::from_args`] with an explicit environment lookup (tests).
    pub fn from_args_and_env(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<EngineConfig, ConfigError> {
        let mut cfg = EngineConfig::default();
        // environment first, arguments override
        let mut pairs: Vec<(String, Option<String>, &'static str)> = Vec::new();
        for (var, key) in [
            ("GV_MODE", "mode"),
            ("GV_SEED", "seed"),
            ("GV_PACKAGES", "packages"),
            ("GV_LOG", "log"),
            ("GV_HOT_RELOAD", "hot-reload"),
            ("GV_BUNDLES", "bundle"),
        ] {
            if let Some(v) = env(var).filter(|v| !v.trim().is_empty()) {
                pairs.push((key.to_string(), Some(v), "env"));
            }
        }
        let mut i = 0;
        while i < args.len() {
            let a = args[i].trim();
            i += 1;
            if a.is_empty() {
                continue;
            }
            if a == "-h" || a == "--help" || a == "-help" {
                return Err(ConfigError { message: usage(), help: true });
            }
            let Some(body) = a.strip_prefix("--") else {
                return Err(bad(format!("unexpected argument '{a}' (options look like --key=value)")));
            };
            let (key, value) = match body.split_once('=') {
                Some((k, v)) => (k.to_string(), Some(v.to_string())),
                None => (body.to_string(), None),
            };
            let key = key.replace('_', "-").to_ascii_lowercase();
            let Some(opt) = OPTS.iter().find(|o| o.name == key) else {
                let similar = gv_core::registry::similar(&key, OPTS.iter().map(|o| o.name));
                let hint = if similar.is_empty() { String::new() } else { format!(" (did you mean --{}?)", similar.join(", --")) };
                return Err(bad(format!("unknown option --{key}{hint}")));
            };
            let value = match (opt.value, value) {
                (Some(_), Some(v)) => Some(v),
                (Some(_), None) => match args.get(i) {
                    Some(next) if !next.starts_with("--") => {
                        i += 1;
                        Some(next.clone())
                    }
                    // a bare --control dials the bridge that gv-mcp advertises (auto)
                    _ if key == "control" => Some("auto".to_string()),
                    _ => return Err(bad(format!("--{key} needs a value: --{key}={}", opt.value.unwrap_or("VALUE")))),
                },
                // flags accept =true/=false (URL params like ?paused=1)
                (None, Some(v)) => match v.trim().to_ascii_lowercase().as_str() {
                    "" | "1" | "true" | "yes" | "on" => None,
                    "0" | "false" | "no" | "off" => Some("false".to_string()),
                    _ => return Err(bad(format!("--{key} is a flag; use --{key} or --{key}=false"))),
                },
                (None, None) => None,
            };
            pairs.push((key, value, "arg"));
        }
        let (mut control_url, mut control_auto, mut control_token, mut control_name) = (None, false, None, None);
        // --bundle accumulates; arguments replace GV_BUNDLES rather than add to it
        let mut bundle_args = false;
        for (key, value, src) in pairs {
            let v = value.clone().unwrap_or_default();
            let flag_on = value.as_deref() != Some("false");
            match key.as_str() {
                "mode" => {
                    cfg.mode = RunMode::parse(&v).ok_or_else(|| bad(format!("--mode: '{v}' (expected windowed, headless or nogpu)")))?
                }
                "ticks" => cfg.ticks = Some(num(&key, &v)?),
                "print-hash" => cfg.print_hash = flag_on,
                "seed" => cfg.seed = num(&key, &v)?,
                "scene" => cfg.scene = Some(v).filter(|s| !s.trim().is_empty()),
                "mods" => {
                    cfg.mods = match v.as_str() {
                        "" | "true" | "1" | "on" => true,
                        "false" | "0" | "off" => false,
                        _ => return Err(bad(format!("--mods={v}: expected true or false"))),
                    }
                }
                "bundle" => {
                    if src == "arg" && !bundle_args {
                        bundle_args = true;
                        cfg.bundles.clear();
                    }
                    cfg.bundles.extend(v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from));
                }
                "packages" => {
                    cfg.package_roots = v.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).collect();
                }
                "control" => {
                    let u = v.trim();
                    if u.is_empty() || u.eq_ignore_ascii_case("auto") {
                        control_auto = true;
                    } else {
                        control_url = Some(u.to_string());
                    }
                }
                "control-token" => control_token = Some(v).filter(|t| !t.is_empty()),
                "control-name" => control_name = Some(v.trim().to_string()).filter(|n| !n.is_empty()),
                "width" | "height" => {
                    let px: u32 = num(&key, &v)?;
                    let max = gv_gfx::MAX_TARGET_SIZE;
                    if !(16..=max).contains(&px) {
                        return Err(bad(format!("--{key}={px} is out of range 16..{max}")));
                    }
                    if key == "width" {
                        cfg.width = px;
                    } else {
                        cfg.height = px;
                    }
                }
                "screenshot" => cfg.screenshot = Some(PathBuf::from(v)),
                "exit-after" => {
                    let s: f64 = num(&key, &v)?;
                    if !(s.is_finite() && s >= 0.0) {
                        return Err(bad(format!("--exit-after={v}: expected seconds ≥ 0")));
                    }
                    cfg.exit_after = Some(s);
                }
                "timescale" => {
                    let t: f64 = num(&key, &v)?;
                    if !(t.is_finite() && (0.0..=64.0).contains(&t)) {
                        return Err(bad(format!("--timescale={v}: expected 0..64")));
                    }
                    cfg.timescale = t;
                }
                "paused" => cfg.paused = flag_on,
                "audio" => {
                    cfg.audio = Some(AudioMode::parse(&v).ok_or_else(|| bad(format!("--audio: '{v}' (expected device, virtual or off)")))?)
                }
                "title" => cfg.title = v,
                "fullscreen" => cfg.fullscreen = flag_on,
                "msaa" => {
                    let n: u32 = num(&key, &v)?;
                    if ![1, 2, 4, 8].contains(&n) {
                        return Err(bad(format!("--msaa={n}: expected 1, 2, 4 or 8")));
                    }
                    cfg.msaa = n;
                }
                "log" => {
                    let l = v.trim().to_ascii_lowercase();
                    if l != "off" && gv_core::log::parse_level(&l).is_none() {
                        return Err(bad(format!("--log={v}: expected error, warn, info, debug, trace or off")));
                    }
                    cfg.log = Some(l);
                }
                "hot-reload" => {
                    cfg.hot_reload = Some(match v.trim().to_ascii_lowercase().as_str() {
                        "on" | "true" | "1" | "yes" => true,
                        "off" | "false" | "0" | "no" => false,
                        _ => return Err(bad(format!("--hot-reload={v}: expected on or off"))),
                    })
                }
                _ => {}
            }
        }
        // arguments, then GV_CONTROL_URL / GV_CONTROL_TOKEN / GV_CONTROL_NAME; an explicit URL
        // beats `auto`, so a shell-resolved `--control=ws://…` wins over the page's `?control=auto`
        let env_var = |k: &str| env(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        cfg.control = ControlConfig {
            url: control_url.or(control_auto.then(|| "auto".to_string())).or_else(|| env_var("GV_CONTROL_URL")),
            token: control_token.or_else(|| env_var("GV_CONTROL_TOKEN")),
            client_name: control_name.or_else(|| env_var("GV_CONTROL_NAME")).unwrap_or_else(default_client_name),
        };
        cfg.args = redact_args(args);
        Ok(cfg)
    }

    /// Effective audio mode (explicit, else device when windowed, virtual otherwise).
    pub fn audio_mode(&self) -> AudioMode {
        self.audio.unwrap_or(if self.mode == RunMode::Windowed { AudioMode::Device } else { AudioMode::Virtual })
    }

    /// Headless/nogpu with `--ticks`: run ticks as fast as possible instead of in real time.
    pub fn fast(&self) -> bool {
        self.mode != RunMode::Windowed && self.ticks.is_some()
    }

    /// Effective hot reload: `--hot-reload`, else on only for a person editing files while the
    /// game runs: a native debug build, not fast (`--ticks`), not `--paused`, no agent bridge
    /// (`--control`) and no `--exit-after`. An edit lands at whatever tick the file watcher sees
    /// it, so hashed, scripted and agent runs keep it off unless asked (`assets.reload` reloads
    /// on demand, between ticks).
    pub fn hot_reload(&self) -> bool {
        self.hot_reload.unwrap_or(
            cfg!(debug_assertions)
                && !cfg!(target_os = "emscripten")
                && !self.fast()
                && !self.paused
                && self.control.url.is_none()
                && self.exit_after.is_none(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<EngineConfig, ConfigError> {
        let a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        EngineConfig::from_args_and_env(&a, &|_| None)
    }

    #[test]
    fn parses_all_forms() {
        let c = parse(&["--mode=nogpu", "--ticks", "600", "--print-hash", "--seed=7", "--width=640", "--paused=1", "--audio=off"]).unwrap();
        assert_eq!(c.mode, RunMode::NoGpu);
        assert_eq!(c.ticks, Some(600));
        assert!(c.print_hash && c.paused && c.fast());
        assert_eq!((c.seed, c.width, c.height), (7, 640, 720));
        assert_eq!(c.audio_mode(), AudioMode::Off);
        let c = parse(&["--packages=a, b;c", "--print_hash=false", "--exit-after=2.5", "--scene=core:/s.scene.json"]).unwrap();
        assert_eq!(c.package_roots, vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")]);
        assert!(!c.print_hash);
        assert_eq!(c.exit_after, Some(2.5));
        assert_eq!(c.scene.as_deref(), Some("core:/s.scene.json"));
        assert_eq!(c.mode, RunMode::Windowed);
        assert_eq!(c.audio_mode(), AudioMode::Device);
        assert!(!c.fast());
    }

    #[test]
    fn bundles_accumulate_and_arguments_replace_the_env() {
        let c = parse(&["--bundle=a.gvpk", "--bundle", "http://h/b.gvpk#sha256=00, c.gvpk"]).unwrap();
        assert_eq!(c.bundles, ["a.gvpk", "http://h/b.gvpk#sha256=00", "c.gvpk"]);
        let env = |k: &str| (k == "GV_BUNDLES").then(|| "e.gvpk,f.gvpk".to_string());
        assert_eq!(EngineConfig::from_args_and_env(&[], &env).unwrap().bundles, ["e.gvpk", "f.gvpk"]);
        assert_eq!(EngineConfig::from_args_and_env(&["--bundle=x.gvpk".into()], &env).unwrap().bundles, ["x.gvpk"]);
        assert!(parse(&["--bundle"]).unwrap_err().message.contains("needs a value"));
        assert!(parse(&["--bundles=x"]).unwrap_err().message.contains("did you mean --bundle"));
    }

    #[test]
    fn errors_are_helpful() {
        let e = parse(&["--tick=5"]).unwrap_err();
        assert!(e.message.contains("did you mean --ticks"), "{e}");
        assert!(parse(&["--mode=gpu"]).unwrap_err().message.contains("windowed"));
        assert!(parse(&["--ticks=abc"]).unwrap_err().message.contains("not a valid number"));
        assert!(parse(&["--ticks"]).unwrap_err().message.contains("needs a value"));
        assert!(parse(&["nogpu"]).unwrap_err().message.contains("unexpected argument"));
        assert!(parse(&["--paused=maybe"]).is_err());
        assert!(parse(&["--width=3"]).is_err());
        // render-3: larger than the renderer's offscreen limit is refused at startup, not on
        // the first frame (which used to stop headless rendering and screenshots for good)
        assert!(parse(&["--width=9000"]).unwrap_err().message.contains("16..8192"));
        assert!(parse(&["--height=8192"]).is_ok());
        assert!(parse(&["--timescale=-1"]).is_err());
        assert!(parse(&["--log=loud"]).is_err());
        let h = parse(&["--help"]).unwrap_err();
        assert!(h.help && h.message.contains("--mode="));
    }

    #[test]
    fn env_defaults_and_args_override() {
        let env = |k: &str| match k {
            "GV_MODE" => Some("headless".to_string()),
            "GV_SEED" => Some("9".to_string()),
            _ => None,
        };
        let c = EngineConfig::from_args_and_env(&[], &env).unwrap();
        assert_eq!((c.mode, c.seed), (RunMode::Headless, 9));
        let c = EngineConfig::from_args_and_env(&["--mode=nogpu".to_string()], &env).unwrap();
        assert_eq!((c.mode, c.seed), (RunMode::NoGpu, 9));
    }

    #[test]
    fn control_args_reach_control_config() {
        let c = parse(&["--control=ws://127.0.0.1:1/engine", "--control-token", "abc"]).unwrap();
        assert_eq!(c.control.url.as_deref(), Some("ws://127.0.0.1:1/engine"));
        assert_eq!(c.control.token.as_deref(), Some("abc"));
        assert_eq!(c.control.client_name, default_client_name());
        assert_eq!(parse(&[]).unwrap().control.url, None);
    }

    /// engine_tools-7: --control-name / GV_CONTROL_NAME are kept, not replaced by the default.
    #[test]
    fn control_name_from_args_and_env() {
        let c = parse(&["--mode=nogpu", "--control=ws://127.0.0.1:1/engine", "--control-name=left"]).unwrap();
        assert_eq!(c.control.client_name, "left");
        let env = |k: &str| match k {
            "GV_CONTROL_NAME" => Some("right".to_string()),
            "GV_CONTROL_URL" => Some("ws://127.0.0.1:2/engine".to_string()),
            "GV_CONTROL_TOKEN" => Some("t".to_string()),
            _ => None,
        };
        let c = EngineConfig::from_args_and_env(&[], &env).unwrap();
        assert_eq!(c.control.client_name, "right");
        assert_eq!(c.control.url.as_deref(), Some("ws://127.0.0.1:2/engine"));
        assert_eq!(c.control.token.as_deref(), Some("t"));
        let c = EngineConfig::from_args_and_env(&["--control-name=arg".to_string()], &env).unwrap();
        assert_eq!(c.control.client_name, "arg", "arguments override the environment");
    }

    /// agent-friction 7: `engine.mode.args` (EngineCtl.args) never carries the bridge token, in
    /// any spelling or position, while the control config still gets it.
    #[test]
    fn args_are_kept_without_the_token() {
        let c = parse(&[
            "--mode=nogpu",
            "--control=ws://127.0.0.1:1/engine/e1?paused=1&token=s3cret",
            "--Control_Token=s3cret",
            "--control-token",
            "s3cret",
            "--seed=7",
        ])
        .unwrap();
        assert_eq!(c.control.token.as_deref(), Some("s3cret"));
        assert!(!c.args.iter().any(|a| a.contains("s3cret")), "{:?}", c.args);
        assert_eq!(
            c.args,
            [
                "--mode=nogpu",
                "--control=ws://127.0.0.1:1/engine/e1?paused=1&token=<redacted>",
                "--Control_Token=<redacted>",
                "--control-token",
                "<redacted>",
                "--seed=7"
            ]
        );
        let c = parse(&["--control", "ws://127.0.0.1:1/engine?token=s3cret", "--control-token", "--paused"]).unwrap_err();
        assert!(c.message.contains("needs a value"), "{c}");
        assert_eq!(redact_args(&["--control-token".into()]), ["--control-token"], "nothing to hide");
        assert_eq!(redact_args(&["--scene=token=x".into(), "plain".into()]), ["--scene=token=x", "plain"]);
    }

    /// engine_tools-18: a bare --control means auto; an explicit URL beats auto in any order.
    #[test]
    fn bare_control_is_auto_and_urls_beat_auto() {
        for args in [&["--control"][..], &["--control", "--paused"], &["--control=auto"], &["--control="]] {
            let c = parse(args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
            assert!(c.control.is_auto(), "{args:?}: {:?}", c.control.url);
        }
        assert!(parse(&["--control", "--paused"]).unwrap().paused);
        // the web shell's resolved URL (Module.arguments) precedes the page's ?control=auto
        let c = parse(&["--control=ws://127.0.0.1:5/engine", "--control-token=k", "--control=auto"]).unwrap();
        assert_eq!(c.control.url.as_deref(), Some("ws://127.0.0.1:5/engine"));
        assert_eq!(c.control.token.as_deref(), Some("k"));
        let c = parse(&["--control=auto", "--control=ws://127.0.0.1:6/engine"]).unwrap();
        assert_eq!(c.control.url.as_deref(), Some("ws://127.0.0.1:6/engine"));
        assert!(usage().contains("--control=URL|auto"));
    }
}
