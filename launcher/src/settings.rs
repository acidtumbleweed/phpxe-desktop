//! This computer's own settings for every phpxe-desktop app (~/.config/phpxe-desktop/settings.json, or the file in
//! $PHPXE_SETTINGS): workarounds for graphics drivers and video decoders that WebKitGTK and GStreamer read from the
//! environment. Each app's launcher applies them first thing (`apply`), before any thread starts, so they reach the
//! window's WebKit and its media pipeline. xe-control (the control panel) edits the file through `settings set/env`.
//!
//! The person's own environment always wins: a variable that's already set is never changed (a terminal's
//! `WEBKIT_DISABLE_DMABUF_RENDERER=1 app` beats the file).

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    #[default]
    Auto,
    On,
    Off,
}

impl Choice {
    fn parse(s: &str) -> Result<Choice> {
        Ok(match s {
            "auto" => Choice::Auto,
            "on" => Choice::On,
            "off" => Choice::Off,
            _ => bail!("\"{s}\" isn't auto, on or off"),
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// WebKit's DMA-BUF renderer. auto = off where NVIDIA's own driver is loaded (black or frozen video windows).
    pub dmabuf: Choice,
    /// WebKit's accelerated compositing. off = WEBKIT_DISABLE_COMPOSITING_MODE (blank windows on some drivers and VMs).
    pub compositing: Choice,
    /// Video decoded by the graphics card (VA-API, NVDEC). off = software decoding only (a decoder that hangs).
    pub hardware_video: Choice,
    /// GTK's display backend: "" (the desktop's), "x11" or "wayland".
    pub backend: String,
    /// More variables for apps' windows, only names in `ENV_PREFIXES`.
    pub env: BTreeMap<String, String>,
}

/// The only variables the file may set: graphics, media and toolkit ones. Never the loader's (LD_*), PATH or PHPXE_*:
/// the file reaches every app.
pub const ENV_PREFIXES: &[&str] = &[
    "WEBKIT_", "GST_", "GDK_", "GTK_", "GSK_", "LIBGL_", "MESA_", "__GL_", "__NV_", "__EGL_", "LIBVA_", "VDPAU_",
];

/// Hardware video decoders GStreamer would pick (VA-API, the older vaapi plugin, NVDEC, V4L2).
const HW_DECODERS: &[&str] = &[
    "vah264dec", "vah265dec", "vavp8dec", "vavp9dec", "vaav1dec", "vampeg2dec", "vaapidecodebin", "vaapih264dec",
    "vaapih265dec", "vaapivp9dec", "vaapiav1dec", "nvh264dec", "nvh265dec", "nvvp9dec", "nvav1dec", "nvh264sldec",
    "nvh265sldec", "v4l2h264dec", "v4l2h265dec",
];

/// What the computer is like, as far as the settings care.
#[derive(Serialize, Clone, Debug, Default)]
pub struct System {
    /// NVIDIA's own driver is loaded.
    pub nvidia: bool,
}

impl System {
    pub fn detect() -> System {
        System { nvidia: Path::new("/sys/module/nvidia").exists() || Path::new("/proc/driver/nvidia").exists() }
    }
}

/// One variable an app sets, and why.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Var {
    pub name: String,
    pub value: String,
    pub why: String,
}

pub fn path() -> PathBuf {
    match std::env::var_os("PHPXE_SETTINGS") {
        Some(p) => PathBuf::from(p),
        None => dirs::config_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("phpxe-desktop").join("settings.json"),
    }
}

/// The file's settings; none (or a file that isn't valid) = the defaults, so a broken file never stops an app.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn load() -> Settings {
    read(&path()).unwrap_or_default()
}

pub fn read(p: &Path) -> Result<Settings> {
    if !p.exists() {
        return Ok(Settings::default());
    }
    serde_json::from_str(&fs::read_to_string(p)?).with_context(|| format!("{} isn't valid", p.display()))
}

pub fn write(p: &Path, s: &Settings) -> Result<()> {
    check(s)?;
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(s)? + "\n")?;
    fs::rename(&tmp, p)?;
    Ok(())
}

pub fn env_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && ENV_PREFIXES.iter().any(|p| name.starts_with(p) && name.len() > p.len())
}

pub fn check(s: &Settings) -> Result<()> {
    if !matches!(s.backend.as_str(), "" | "x11" | "wayland") {
        bail!("backend is \"\", \"x11\" or \"wayland\" (not \"{}\")", s.backend);
    }
    for (k, v) in &s.env {
        if !env_name_ok(k) {
            bail!("{k} can't be set here: only {} variables", ENV_PREFIXES.join(" "));
        }
        if v.contains('\0') || v.len() > 1000 {
            bail!("{k}'s value is too long or has a NUL");
        }
    }
    Ok(())
}

/// The variables these settings ask for on this computer (before the environment's own are taken into account).
pub fn plan(s: &Settings, sys: &System) -> Vec<Var> {
    let mut out = Vec::new();
    let mut add = |name: &str, value: String, why: &str| out.push(Var { name: name.into(), value, why: why.into() });
    match s.dmabuf {
        Choice::Off => add("WEBKIT_DISABLE_DMABUF_RENDERER", "1".into(), "DMA-BUF renderer: off"),
        Choice::Auto if sys.nvidia => add("WEBKIT_DISABLE_DMABUF_RENDERER", "1".into(), "DMA-BUF renderer: auto, and NVIDIA's driver is loaded"),
        _ => {}
    }
    if s.compositing == Choice::Off {
        add("WEBKIT_DISABLE_COMPOSITING_MODE", "1".into(), "accelerated compositing: off");
    }
    if s.hardware_video == Choice::Off {
        add("GST_PLUGIN_FEATURE_RANK", HW_DECODERS.iter().map(|d| format!("{d}:NONE")).collect::<Vec<_>>().join(","), "hardware video decoding: off");
    }
    if !s.backend.is_empty() {
        add("GDK_BACKEND", s.backend.clone(), "display backend");
    }
    for (k, v) in &s.env {
        if env_name_ok(k) {
            add(k, v.clone(), "your own variable");
        }
    }
    // A variable of your own wins over one an option sets (the later one).
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Var> = out.into_iter().rev().filter(|v| seen.insert(v.name.clone())).collect();
    out.reverse();
    out
}

/// What an app started now would set: the plan minus the variables the environment already has.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn effective(s: &Settings, sys: &System) -> Vec<Var> {
    plan(s, sys).into_iter().filter(|v| std::env::var_os(&v.name).is_none()).collect()
}

static APPLIED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Sets them in this process (for its WebKit and the web processes WebKit starts). Only while it has no other threads
/// (first thing in main).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn apply() {
    let vars = effective(&load(), &System::detect());
    for v in &vars {
        // SAFETY: called first thing in main, before any thread exists.
        unsafe { std::env::set_var(&v.name, &v.value) };
    }
    let _ = APPLIED.set(vars.into_iter().map(|v| v.name).collect());
}

/// The variables `apply` set: taken out again for the app's PHP (server.rs), so programs it starts (xe-control's
/// `settings --json`, apps opened from xe-market) see the computer's own environment, and read the file themselves.
pub fn applied() -> &'static [String] {
    APPLIED.get().map(Vec::as_slice).unwrap_or(&[])
}

/// `phpxe-desktop settings`: show (`--json` for programs), `set <key> <value>`, `env <NAME> [value]`, `reset`.
pub fn command(args: &[&str]) -> Result<()> {
    let p = path();
    match args {
        [] | ["show"] => {
            let s = read(&p)?;
            let sys = System::detect();
            println!("Settings for every app's window ({}{}):", p.display(), if p.exists() { "" } else { ", not written yet: the defaults" });
            println!("  dmabuf         {}", word(s.dmabuf));
            println!("  compositing    {}", word(s.compositing));
            println!("  hardwareVideo  {}", word(s.hardware_video));
            println!("  backend        {}", if s.backend.is_empty() { "the desktop's" } else { &s.backend });
            for (k, v) in &s.env {
                println!("  env {k}={v}");
            }
            println!("\nThis computer: NVIDIA's driver {}", if sys.nvidia { "loaded" } else { "not loaded" });
            let plan = plan(&s, &sys);
            if plan.is_empty() {
                println!("Apps set nothing extra.");
            }
            for v in &plan {
                let mine = std::env::var(&v.name).ok();
                match mine {
                    Some(m) => println!("  {}={}  ({}; your environment's {} wins)", v.name, v.value, v.why, m),
                    None => println!("  {}={}  ({})", v.name, v.value, v.why),
                }
            }
        }
        ["--json"] | ["show", "--json"] => println!("{}", serde_json::to_string_pretty(&json(&p)?)?),
        ["set", key, value] => {
            let mut s = read(&p)?;
            match *key {
                "dmabuf" => s.dmabuf = Choice::parse(value)?,
                "compositing" => s.compositing = Choice::parse(value)?,
                "hardwareVideo" | "hardware-video" => s.hardware_video = Choice::parse(value)?,
                "backend" => s.backend = if *value == "auto" { String::new() } else { value.to_string() },
                other => bail!("there's no setting \"{other}\" (dmabuf, compositing, hardwareVideo, backend)"),
            }
            write(&p, &s)?;
            println!("{key} = {value}. Apps opened from now on use it.");
        }
        ["env", name] => {
            let mut s = read(&p)?;
            s.env.remove(*name);
            write(&p, &s)?;
            println!("{name} removed.");
        }
        ["env", name, value] => {
            let mut s = read(&p)?;
            s.env.insert(name.to_string(), value.to_string());
            write(&p, &s)?;
            println!("{name}={value}. Apps opened from now on use it.");
        }
        ["reset"] => {
            write(&p, &Settings::default())?;
            println!("Back to the defaults.");
        }
        _ => bail!("phpxe-desktop settings [--json] | set <dmabuf|compositing|hardwareVideo> <auto|on|off> | set backend <auto|x11|wayland> | env <NAME> [value] | reset"),
    }
    Ok(())
}

fn word(c: Choice) -> &'static str {
    match c {
        Choice::Auto => "auto",
        Choice::On => "on",
        Choice::Off => "off",
    }
}

/// The settings as a program reads them (`settings --json`, part of `info --json`).
pub fn json(p: &Path) -> Result<serde_json::Value> {
    let s = read(p)?;
    let sys = System::detect();
    let plan: Vec<serde_json::Value> = plan(&s, &sys)
        .into_iter()
        .map(|v| {
            let mine = std::env::var(&v.name).ok();
            serde_json::json!({ "name": v.name, "value": v.value, "why": v.why, "environment": mine })
        })
        .collect();
    Ok(serde_json::json!({
        "path": p.display().to_string(),
        "exists": p.exists(),
        "settings": s,
        "system": sys,
        "sets": plan,
        "envPrefixes": ENV_PREFIXES,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_turns_dmabuf_off_only_with_nvidia() {
        let s = Settings::default();
        assert!(plan(&s, &System { nvidia: false }).is_empty());
        let p = plan(&s, &System { nvidia: true });
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].name.as_str(), p[0].value.as_str()), ("WEBKIT_DISABLE_DMABUF_RENDERER", "1"));
        let on = Settings { dmabuf: Choice::On, ..Default::default() };
        assert!(plan(&on, &System { nvidia: true }).is_empty(), "on keeps it even with NVIDIA");
        let off = Settings { dmabuf: Choice::Off, ..Default::default() };
        assert_eq!(plan(&off, &System { nvidia: false }).len(), 1);
    }

    #[test]
    fn the_other_options_and_own_variables() {
        let mut s = Settings { compositing: Choice::Off, hardware_video: Choice::Off, backend: "x11".into(), ..Default::default() };
        s.env.insert("GST_DEBUG".into(), "2".into());
        let names: Vec<String> = plan(&s, &System::default()).into_iter().map(|v| v.name).collect();
        assert_eq!(names, ["WEBKIT_DISABLE_COMPOSITING_MODE", "GST_PLUGIN_FEATURE_RANK", "GDK_BACKEND", "GST_DEBUG"]);
        let rank = plan(&s, &System::default()).into_iter().find(|v| v.name == "GST_PLUGIN_FEATURE_RANK").unwrap().value;
        assert!(rank.contains("vah264dec:NONE") && rank.contains("nvh264dec:NONE"));
        check(&s).unwrap();
    }

    #[test]
    fn only_graphics_and_media_variables() {
        for bad in ["LD_PRELOAD", "PATH", "PHPXE_TOKEN", "WEBKIT_", "webkit_x", "GST DEBUG"] {
            let mut s = Settings::default();
            s.env.insert(bad.into(), "1".into());
            assert!(check(&s).is_err(), "{bad} refused");
            assert!(plan(&s, &System::default()).is_empty(), "{bad} never applied");
        }
        assert!(check(&Settings { backend: "mir".into(), ..Default::default() }).is_err());
    }

    #[test]
    fn written_read_back_and_unknown_keys_kept_out() {
        let dir = std::env::temp_dir().join(format!("pxd-settings-{}", std::process::id()));
        let p = dir.join("settings.json");
        let mut s = Settings { dmabuf: Choice::Off, ..Default::default() };
        s.env.insert("WEBKIT_DEBUG".into(), "all".into());
        write(&p, &s).unwrap();
        assert_eq!(read(&p).unwrap(), s);
        fs::write(&p, r#"{"dmabuf":"on","later":"a key from a newer version"}"#).unwrap();
        assert_eq!(read(&p).unwrap().dmabuf, Choice::On);
        fs::write(&p, "not json").unwrap();
        assert!(read(&p).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
