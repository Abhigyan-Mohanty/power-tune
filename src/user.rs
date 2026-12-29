//! The user's side: reads the current values and passes changes on, the privileged ones to the root helper.
use crate::model::*;
use crate::nvml::Gpu;
use crate::sys::{self, io_err, run};
use crate::Res;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use Val::*;

const HELPER: &str = "/usr/local/sbin/power-tune-helper";
const POWER: [(&str, char); 3] = [("adaptive", '0'), ("max", '1'), ("auto", '2')];
pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);

fn power_mode() -> Option<Val> {
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        return None;
    }
    let out = run(&["nvidia-settings", "-t", "-q", "[gpu:0]/GPUPowerMizerMode"]).1;
    let c = out.lines().next()?.trim().chars().next()?;
    POWER.iter().find(|p| p.1 == c).map(|p| S(p.0))
}

/// The commands are independent and slow (some are Python programs), so they run at the same time.
pub fn current(g: &Gpu) -> State {
    let ask = |cmd: &[&str], key: &str| {
        let (code, out) = run(cmd);
        if code == 0 { parse(key, &out).ok().map(|i| i.1) } else { None }
    };
    let (power, profile, prime, fan) = std::thread::scope(|s| {
        let power = s.spawn(power_mode);
        let prof = s.spawn(|| ask(&["powerprofilesctl", "get"], "profile"));
        let prime = s.spawn(|| ask(&["prime-select", "query"], "prime"));
        let fan = run(&["systemctl", "is-active", "gpu-priority-fan"]).1 == "active";
        (power.join().ok().flatten(), prof.join().ok().flatten(), prime.join().ok().flatten(), fan)
    });
    let c = Conf::load();
    let on = |b: bool| Some(S(if b { "on" } else { "off" }));
    let mut m = State::from([
        ("limit", Some(c.get("limit").unwrap_or(N(FIRMWARE_LIMIT)))),
        ("core", g.offset("core").map(|v| N(v as i64))),
        ("mem", g.offset("mem").map(|v| N(v as i64))),
        ("boot", Some(c.get("boot").unwrap_or(S("off")))),
        ("epp", Some(c.get("epp").unwrap_or(S("auto")))),
        ("fwcap", Some(c.get("fwcap").unwrap_or(S("off")))),
        ("turbo", sys::read_num(&format!("{PSTATE}/no_turbo")).and_then(|v| on(v == 0))),
        ("fan", on(fan)),
        ("fanlevel", if fan { None } else { fan_level() }),
        ("power", power),
        ("profile", profile),
        ("prime", prime),
    ]);
    for k in ["cpuw", "cpuburst", "window", "cpumin", "cpumax"] {
        m.insert(k, cpu_get(k).map(N));
    }
    m
}

/// What has to change to get from `cur` to `want`.
pub fn changes(cur: &State, want: &[Item]) -> Vec<Item> {
    want.iter().filter(|(k, v)| cur[k].is_some_and(|now| now != *v)).copied().collect()
}

/// `changes` for the stock settings, plus saved values that are not in force at the moment.
pub fn reset_items(cur: &State) -> Vec<Item> {
    let c = Conf::load();
    stock().into_iter().filter(|(k, v)| cur[k].is_some_and(|now| now != *v) || c.get(k).is_some_and(|s| s != *v)).collect()
}

/// Runs a command and collects its output; its errors go to the terminal when `tty` is set (sudo asks there).
fn exec(cmd: &[String], tty: bool) -> Res<(i32, String)> {
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]).stdout(Stdio::piped()).stderr(if tty { Stdio::inherit() } else { Stdio::piped() });
    if !tty {
        c.stdin(Stdio::null());
    }
    let o = c.spawn().and_then(|child| child.wait_with_output()).map_err(|e| io_err(e, &cmd[0]))?;
    if INTERRUPTED.swap(false, Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    Ok((o.status.code().unwrap_or(1), text.trim().to_string()))
}

fn helper(args: Vec<String>, tty: bool) -> Vec<String> {
    let path = sys::p(HELPER);
    if !std::path::Path::new(&path).exists() {
        return vec!["power-tune is not installed yet; run its install.sh".into()];
    }
    let cmd = [vec![if tty { "sudo" } else { "pkexec" }.into(), path], args].concat();
    match exec(&cmd, tty) {
        Ok((0, _)) => vec![],
        Ok((126, _)) if !tty => vec!["cancelled, nothing was changed as root".into()],
        Ok((_, out)) if out.is_empty() => vec!["not applied".into()],
        Ok((_, out)) => out.lines().map(str::to_string).collect(),
        Err(e) => vec![e],
    }
}

/// Applies the changes with one password prompt: in the terminal (`tty`) or in a desktop window. Returns what failed.
pub fn apply(items: &[Item], tty: bool) -> Vec<String> {
    if let Err(e) = check_together(items) {
        return vec![e];
    }
    let get = |k: &str| items.iter().rev().find(|i| i.0 == k).map(|i| i.1);
    let mut bad = vec![];
    let simple = |key: &str, cmd: &[&str]| -> Option<String> {
        match exec(&cmd.iter().map(|s| s.to_string()).collect::<Vec<_>>(), false) {
            Ok((0, _)) => None,
            Ok((_, out)) => Some(format!("{key}: {}", out.lines().last().unwrap_or("not applied"))),
            Err(e) => Some(format!("{key}: {e}")),
        }
    };
    // the power mode first: it resets the energy preference
    if let Some(v) = get("profile") {
        bad.extend(simple("profile", &["powerprofilesctl", "set", &v.to_string()]));
    }
    let mut root: Vec<String> = items.iter().filter(|i| def(i.0).is_some_and(|d| d.who != Who::User)).map(|(k, v)| format!("{k}={v}")).collect();
    if get("profile").is_some() && get("epp").is_none() && let Some(v) = Conf::load().get("epp") {
        root.push(format!("epp={v}"));
    }
    if !root.is_empty() {
        root.insert(0, "set".into());
        bad.extend(helper(root, tty));
    }
    if let Some(v) = get("power") {
        let mode = POWER.iter().find(|p| S(p.0) == v).map_or('2', |p| p.1);
        bad.extend(simple("power", &["nvidia-settings", "-a", &format!("[gpu:0]/GPUPowerMizerMode={mode}")]));
        if power_mode() != Some(v) {
            bad.push("power: the driver did not accept it".into());
        }
    }
    bad
}

/// The status line after `apply`.
pub fn summary(items: &[Item], bad: &[String]) -> String {
    if !bad.is_empty() {
        return format!("Failed: {}", bad.join("; "));
    }
    format!("Applied.{}", if items.iter().any(|i| needs_reboot(i.0)) { " Reboot for it to take full effect." } else { "" })
}
