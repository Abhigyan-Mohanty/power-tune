//! The root side: the only code that writes settings to the system. Everything asked for is checked before anything is written.
use crate::model::*;
use crate::nvml::Gpu;
use crate::sys::{self, list, run};
use crate::Res;
use Val::*;

const HOOK: &str = "/usr/local/sbin/mx330-set-limit"; // also runs before every load of the NVIDIA driver
const PRIORITY: &str = "/usr/local/sbin/power-tune-gpu-priority"; // root's own copy of ~/.local/bin/gpu-priority
const USAGE: &str = "power-tune-helper: the part of power-tune that runs as root
  set NAME=VALUE...   check all, then apply and save them
  apply               put the saved settings back (at boot and after sleep)";

fn cpu_write(key: &str, val: i64) -> Res<()> {
    let (paths, unit) = cpu_paths(key);
    if paths.is_empty() {
        return Err("this CPU control is not available".into());
    }
    for p in paths {
        sys::write(&p, &(val * unit).to_string())?;
    }
    match cpu_get(key) {
        Some(v) if v == val => Ok(()),
        // the hardware only has certain burst times
        Some(v) if key == "window" && (v - val).abs() * 4 <= val => Ok(()),
        v => Err(format!("the kernel kept {}", v.map_or("nothing".into(), |v| v.to_string()))),
    }
}

/// Writes one pair of limits; `first` is the one being changed now. Its partner is moved along if it is in the way.
fn pair(c: &mut Conf, (lo, hi): (&'static str, &'static str), first: Option<(&str, i64)>) -> Res<()> {
    let want = |k: &str| match first {
        Some((f, v)) if f == k => Some(v),
        _ => c.num(k),
    };
    let (wlo, whi) = (want(lo), want(hi));
    if wlo.is_none() && whi.is_none() {
        return Ok(());
    }
    let (Some(mut a), Some(mut b)) = (wlo.or_else(|| cpu_get(lo)), whi.or_else(|| cpu_get(hi))) else {
        return Err("this CPU control is not available".into());
    };
    if a > b {
        let keep_lo = first.map_or(wlo.is_some(), |f| f.0 == lo);
        if keep_lo { b = a } else { a = b }
    }
    // raise the upper one first, so the lower one is never above it on the way
    let order = if b >= cpu_get(hi).unwrap_or(0) { [(hi, b), (lo, a)] } else { [(lo, a), (hi, b)] };
    for (k, v) in order {
        cpu_write(k, v)?;
    }
    for (k, v) in [(lo, a), (hi, b)] {
        if first.is_some_and(|f| f.0 == k) || c.num(k).is_some_and(|old| old != v) {
            c.set(k, N(v));
        }
    }
    Ok(())
}

fn turbo(v: Val) -> Res<()> {
    sys::write(&format!("{PSTATE}/no_turbo"), if v == S("off") { "1" } else { "0" })
}

fn epp(v: Val) -> Res<()> {
    let S(name) = v else { return Ok(()) };
    if name == "auto" {
        return Ok(());
    }
    // the performance governor refuses every other preference
    for (file, text) in [("scaling_governor", if name == "performance" { "performance" } else { "powersave" }), ("energy_performance_preference", name)] {
        let paths = list(CPUFREQ, "policy", file);
        if paths.is_empty() {
            return Err("this CPU control is not available".into());
        }
        for p in paths {
            sys::write(&p, text)?;
        }
    }
    Ok(())
}

/// Copies the two power limits in force to the firmware's own registers.
fn firmware_cap(c: &Conf) -> Res<()> {
    if c.get("fwcap") != Some(S("on")) {
        return Ok(());
    }
    for (key, file) in [("cpuburst", "constraint_1_power_limit_uw"), ("cpuw", "constraint_0_power_limit_uw")] {
        let w = cpu_get(key).ok_or("this CPU control is not available")?;
        sys::write(&format!("{MMIO}/{file}"), &(w * 1_000_000).to_string())?;
    }
    Ok(())
}

/// Puts the saved CPU settings back. Returns what failed.
fn cpu_apply(c: &mut Conf) -> Vec<String> {
    let mut bad = vec![];
    let mut note = |what: &str, r: Res<()>| if let Err(e) = r { bad.push(format!("{what}: {e}")) };
    for p in PAIRS {
        note(p.0, pair(c, p, None));
    }
    if let Some(n) = c.num("window") {
        note("window", cpu_write("window", n));
    }
    if let Some(v) = c.get("turbo") {
        note("turbo", turbo(v));
    }
    if let Some(v) = c.get("epp") {
        note("epp", epp(v));
    }
    note("fwcap", firmware_cap(c));
    bad
}

fn limit(c: &mut Conf, v: Val) -> Res<()> {
    let old = c.clone();
    c.set("limit", v);
    c.save()?;
    let hook = sys::p(HOOK); // reads the file just saved
    let out = run(&[&hook]).1;
    if out.contains(&format!("limit set to {v} C")) {
        return Ok(());
    }
    *c = old;
    c.save()?;
    run(&[&hook]);
    Err(if out.is_empty() { "the limit hook is not installed".into() } else { out })
}

fn command(cmd: &[&str]) -> Res<()> {
    let (code, out) = run(cmd);
    if code == 0 { Ok(()) } else { Err(out.lines().last().filter(|l| !l.is_empty()).unwrap_or("not applied").into()) }
}

fn priority_running() -> bool {
    run(&["systemctl", "is-active", "gpu-priority-fan"]).1 == "active"
}

fn fan_level(v: Val) -> Res<()> {
    if priority_running() {
        return if v == S("auto") { Ok(()) } else { Err("turn GPU priority mode off first".into()) };
    }
    if crate::model::fan_level().is_none() {
        return Err("thinkpad_acpi's fan control is off".into());
    }
    sys::write("/proc/acpi/ibm/fan", &format!("level {v}"))
}

fn set(items: &[Item]) -> Vec<String> {
    let mut c = Conf::load();
    let mut bad = vec![];
    let get = |k: &str| items.iter().rev().find(|i| i.0 == k).map(|i| i.1);
    // priority mode first: it overwrites the CPU limits, so the saved ones go back on top
    if let Some(v) = get("fan") {
        if let Err(e) = command(&[&sys::p(PRIORITY), &v.to_string()]) {
            bad.push(format!("fan: {e}"));
        }
        bad.extend(cpu_apply(&mut c));
    }
    // in the table's order, except that the limit comes last: it saves the file itself
    let mut todo: Vec<Item> = DEFS.iter().filter_map(|d| Some((d.key, get(d.key)?))).filter(|i| i.0 != "fan").collect();
    todo.sort_by_key(|i| i.0 == "limit");
    let gpu = std::cell::LazyCell::new(Gpu::new);
    let save = todo.iter().any(|i| i.0 != "limit" && def(i.0).is_some_and(|d| d.who == Who::Saved));
    let mut saved = false;
    for (k, v) in todo {
        if k == "limit" && save {
            saved = true;
            if let Err(e) = c.save() {
                bad.push(e);
                break;
            }
        }
        let r = match (k, v) {
            ("cpuw" | "cpuburst" | "cpumin" | "cpumax", N(n)) => {
                let p = *PAIRS.iter().find(|p| p.0 == k || p.1 == k).expect("a pair");
                pair(&mut c, p, Some((k, n))).and_then(|_| if p.0 == "cpuw" { firmware_cap(&c) } else { Ok(()) })
            }
            ("window", N(n)) => cpu_write(k, n),
            ("turbo", v) => turbo(v),
            ("epp", v) => epp(v),
            ("fwcap", v) => {
                let mut new = c.clone();
                new.set(k, v);
                firmware_cap(&new)
            }
            ("core" | "mem", N(n)) => gpu.set_offset(k, n as i32),
            ("limit", v) => limit(&mut c, v),
            ("fanlevel", v) => fan_level(v),
            ("prime", v) => command(&["prime-select", &v.to_string()]),
            _ => Ok(()),
        };
        match r {
            Ok(()) if def(k).is_some_and(|d| d.who == Who::Saved) => {
                if PAIRS.iter().all(|p| p.0 != k && p.1 != k) {
                    c.set(k, v); // pair() has saved its own
                }
            }
            Ok(()) => {}
            Err(e) => bad.push(format!("{k}: {e}")),
        }
    }
    if save && !saved && let Err(e) = c.save() {
        bad.push(e);
    }
    bad
}

fn apply() -> Vec<String> {
    let mut c = Conf::load();
    let mut bad = cpu_apply(&mut c);
    if c.get("boot") == Some(S("on")) {
        let g = Gpu::new();
        for k in ["core", "mem"] {
            if let Some(n) = c.num(k) && let Err(e) = g.set_offset(k, n as i32) {
                bad.push(format!("{k}: {e}"));
            }
        }
    }
    bad
}

fn command_line(args: &[&str]) -> Res<Vec<String>> {
    match args {
        ["set", items @ ..] if !items.is_empty() => {
            let one = |i: &&str| {
                let (k, v) = i.split_once('=').ok_or(USAGE)?;
                let item = parse(k, v)?;
                if def(k).is_some_and(|d| d.who == Who::User) { Err(format!("{k} is not a root setting")) } else { Ok(item) }
            };
            let items = items.iter().map(one).collect::<Res<Vec<Item>>>()?;
            check_together(&items)?;
            Ok(set(&items))
        }
        ["apply"] => Ok(apply()),
        _ => Err(USAGE.into()),
    }
}

/// Prints one line for each setting that failed.
pub fn main() -> i32 {
    if sys::is_root() {
        // only the system's own programs, whatever PATH came in; no other thread is running yet
        unsafe { std::env::set_var("PATH", "/usr/sbin:/usr/bin:/sbin:/bin") };
    }
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let bad = sys::need_root().and_then(|_| command_line(&args)).unwrap_or_else(|e| vec![e]);
    for b in &bad {
        println!("{b}");
    }
    !bad.is_empty() as i32
}
