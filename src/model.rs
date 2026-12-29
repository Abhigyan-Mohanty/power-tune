//! Every setting in one table, the saved file, the presets and the live readings. Nothing here changes the system.
use crate::nvml::{Gpu, Stats, throttle};
use crate::sys::{self, io_err, list, read, read_num};
use crate::Res;
use std::collections::BTreeMap;
use std::fmt;
use std::os::unix::fs::PermissionsExt;

pub const CONF: &str = "/etc/power-tune.conf";
pub const MSR: &str = "/sys/class/powercap/intel-rapl:0";
pub const MMIO: &str = "/sys/class/powercap/intel-rapl-mmio:0"; // the firmware's own copy; the lower one wins
pub const CPUFREQ: &str = "/sys/devices/system/cpu/cpufreq";
pub const PSTATE: &str = "/sys/devices/system/cpu/intel_pstate";
pub const FIRMWARE_LIMIT: i64 = 87; // what Lenovo's firmware asks for; also the maximum offered here

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Val {
    N(i64),
    S(&'static str),
}
use Val::*;
impl fmt::Display for Val {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            N(n) => write!(f, "{n}"),
            S(s) => f.write_str(s),
        }
    }
}
/// None = this computer does not offer the control right now.
pub type State = BTreeMap<&'static str, Option<Val>>;
pub type Item = (&'static str, Val);

pub enum Kind {
    Num(i64, i64, i64, &'static str), // lowest, highest, step, unit
    Pick(&'static [&'static str]),
}
use Kind::*;
const SWITCH: Kind = Pick(&["off", "on"]);

#[derive(Clone, Copy, PartialEq)]
pub enum Who {
    Saved, // root; kept in CONF and put back at boot and after sleep
    Root,  // root; not kept
    User,
}
use Who::*;

pub struct Def {
    pub key: &'static str,
    pub page: usize,
    pub who: Who,
    pub kind: Kind,
    stock: Option<Val>,
    pub label: &'static str,
    pub help: &'static str,
}
const fn d(key: &'static str, page: usize, who: Who, kind: Kind, stock: Option<Val>, label: &'static str, help: &'static str) -> Def {
    Def { key, page, who, kind, stock, label, help }
}
pub const PAGES: [&str; 3] = ["CPU", "GPU", "Cooling & system"];
pub const DEFS: [Def; 17] = [
    d("cpuw", 0, Saved, Num(5, 51, 1, " W"), Some(N(51)), "Sustained power", "Watts the CPU may use continuously. The main control for heat: the CPU and GPU share a heatpipe, so lower = both cooler. 10-15 W favours the GPU. The firmware has its own cap too; the lower one wins."),
    d("cpuburst", 0, Saved, Num(5, 51, 1, " W"), Some(N(51)), "Burst power", "Watts allowed for short bursts. Lower = fewer temperature spikes. Never below the sustained power: changing one moves the other if needed."),
    d("window", 0, Saved, Num(1, 128, 1, " s"), Some(N(28)), "Burst time", "About how long a burst may last before the sustained power applies."),
    d("cpumax", 0, Saved, Num(400, 4900, 100, " MHz"), Some(N(4900)), "Maximum clock", "Lower = cooler, with less single-core speed; the last GHz costs the most heat. GPU priority mode has its own cap of 70% (about 3400 MHz); the lower one wins."),
    d("cpumin", 0, Saved, Num(400, 4900, 100, " MHz"), Some(N(400)), "Minimum clock", "Leave at 400 unless you see stutter: a higher minimum makes more heat."),
    d("turbo", 0, Saved, SWITCH, Some(S("on")), "Turbo boost", "Off = at most 1.8 GHz. Very cool, but slow."),
    d("epp", 0, Saved, Pick(&["auto", "performance", "balance_performance", "balance_power", "power"]), Some(S("auto")), "Energy preference", "How eagerly the CPU speeds up. auto = the laptop power mode decides, from its next change. Changing the power mode on the desktop overwrites your choice until the next boot or wake."),
    d("fwcap", 0, Saved, SWITCH, Some(S("off")), "Also set firmware's cap", "On = your two power limits are also written to the firmware's own copy, which can otherwise hold the CPU at 5 W. The firmware may change it again at any time."),
    d("limit", 1, Saved, Num(57, 87, 1, " C"), Some(N(57)), "Temperature limit", "The GPU slows down to stay under this. Takes effect after a REBOOT. 87 = the firmware's own value; the CPU may then reach about 95 C. Load tested only to 75."),
    d("core", 1, Saved, Num(-200, 200, 5, " MHz"), Some(N(0)), "Core clock offset", "Works at once. Plus = faster but may crash games; minus = cooler. Go up in small steps and test. A reboot clears it unless kept below."),
    d("mem", 1, Saved, Num(-500, 500, 25, " MHz"), Some(N(0)), "Memory clock offset", "Works at once. Too high shows as flicker, odd textures or a crash. A reboot clears it unless kept below."),
    d("boot", 1, Saved, SWITCH, Some(S("off")), "Keep offsets at boot", "Turn on only after the offsets have survived a long gaming session."),
    d("power", 1, User, Pick(&["auto", "adaptive", "max"]), Some(S("auto")), "GPU power mode", "max keeps the clocks high (hotter when idle). Lasts until you log out."),
    d("profile", 2, User, Pick(&["power-saver", "balanced", "performance"]), Some(S("balanced")), "Laptop power mode", "Performance allows the CPU 25 W; balanced was measured at only 5 W (about 800 MHz under load). Performance runs hot: 96 C in the heat test."),
    d("fan", 2, Root, SWITCH, Some(S("off")), "GPU priority mode", "Caps the CPU (15 W, or your own limits) and uses a stronger fan curve, leaving cooling for the GPU. Until reboot."),
    d("fanlevel", 2, Root, Pick(&["auto", "1", "2", "3", "4", "5", "6", "7", "full-speed"]), Some(S("auto")), "Fan level", "auto = the firmware's own curve. A fixed level does not react to heat, so go back to auto afterwards. Not available while GPU priority mode drives the fan. Until reboot."),
    d("prime", 2, Root, Pick(&["on-demand", "nvidia"]), None, "Which GPU draws", "nvidia = always the MX330; on-demand = Intel, with prime-run for games. Needs a reboot."),
];

pub fn def(key: &str) -> Option<&'static Def> {
    static ALL: &[Def] = &DEFS;
    ALL.iter().find(|d| d.key == key)
}
fn known(key: &str) -> &'static Def {
    def(key).expect("a key of DEFS")
}
pub fn stock() -> Vec<Item> {
    DEFS.iter().filter_map(|d| Some((d.key, d.stock?))).collect()
}

pub fn show(key: &str, v: &Option<Val>) -> String {
    match (v, &known(key).kind) {
        (None, _) => "n/a".into(),
        (Some(N(n)), Num(_, _, _, unit)) if matches!(key, "core" | "mem") => format!("{n:+}{unit}"),
        (Some(v), Num(_, _, _, unit)) => format!("{v}{unit}"),
        (Some(v), _) => v.to_string(),
    }
}

pub fn warning(key: &str, v: Val) -> Option<&'static str> {
    Some(match (key, v) {
        ("core" | "mem", N(1..)) => "Overclocking can freeze the desktop. Save your work first.",
        ("cpumin", N(1801..)) => "A high minimum clock keeps the CPU hot even when it has little to do.",
        ("boot", S("on")) => "If these offsets are unstable, every boot will be too.",
        ("fwcap", S("on")) => "The firmware lowers its cap to protect against heat. This overrides it.",
        ("profile", S("performance")) => "The CPU hit 96 C in performance mode under full load.",
        ("fanlevel", S(l)) if l != "auto" => "A fixed fan level does not speed up when the laptop gets hot.",
        ("prime", _) => "This changes how the desktop starts, from the next reboot.",
        _ => return None,
    })
}
pub fn needs_reboot(key: &str) -> bool {
    matches!(key, "limit" | "prime")
}

pub fn parse(key: &str, text: &str) -> Res<Item> {
    let d = def(key).ok_or_else(|| format!("unknown setting: {key}"))?;
    match d.kind {
        Num(lo, hi, ..) => {
            let n: i64 = text.trim().parse().map_err(|_| format!("{key} needs a whole number"))?;
            if (lo..=hi).contains(&n) { Ok((d.key, N(n))) } else { Err(format!("{key} must be {lo} to {hi}")) }
        }
        Pick(all) => all.iter().find(|c| **c == text).map(|c| (d.key, S(c))).ok_or_else(|| format!("{key} must be one of: {}", all.join(", "))),
    }
}

/// The two settings of a pair may never cross.
pub const PAIRS: [(&str, &str); 2] = [("cpuw", "cpuburst"), ("cpumin", "cpumax")];
pub fn check_together(items: &[Item]) -> Res<()> {
    let get = |k: &str| items.iter().rev().find(|i| i.0 == k).map(|i| i.1);
    for (lo, hi) in PAIRS {
        if let (Some(N(a)), Some(N(b))) = (get(lo), get(hi)) && a > b {
            return Err(format!("{lo} must not be above {hi}"));
        }
    }
    if get("fan") == Some(S("on")) && get("fanlevel").is_some_and(|v| v != S("auto")) {
        return Err("GPU priority mode drives the fan itself; choose one of the two".into());
    }
    Ok(())
}

// ---------- the saved file ----------
/// KEY=value lines, the format of the old gpu-settings.conf. A setting that is not listed is left alone.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Conf(BTreeMap<&'static str, Val>);

fn lines(text: &str) -> Vec<Item> {
    let one = |l: &str| {
        let (k, v) = l.split_once('=')?;
        let k = k.trim().to_lowercase();
        let v = match (def(&k)?.key, v.trim()) {
            ("boot", "0") => "off",
            ("boot", "1") => "on",
            (_, v) => v,
        };
        parse(&k, v).ok() // 0 meant "not set" for the CPU limits, and is out of their range
    };
    text.lines().filter_map(one).collect()
}
fn text(items: impl Iterator<Item = Item>) -> String {
    items.map(|(k, v)| format!("{}={v}\n", k.to_uppercase())).collect()
}

impl Conf {
    pub fn load() -> Conf {
        let mut c = Conf::default();
        for (k, v) in lines(&read(CONF).unwrap_or_default()).into_iter().filter(|i| known(i.0).who == Saved) {
            c.set(k, v);
        }
        c
    }
    pub fn get(&self, key: &str) -> Option<Val> {
        self.0.get(key).copied()
    }
    pub fn num(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|v| if let N(n) = v { Some(n) } else { None })
    }
    /// Stock values are dropped, except the temperature limit: without a line for it the boot hook uses 87.
    pub fn set(&mut self, key: &'static str, v: Val) {
        if known(key).stock == Some(v) && key != "limit" {
            self.0.remove(key);
        } else {
            self.0.insert(key, v);
        }
    }
    pub fn save(&self) -> Res<()> {
        let tmp = format!("{CONF}.new");
        sys::write(&tmp, &format!("# written by power-tune\n{}", text(self.0.iter().map(|(k, v)| (*k, *v)))))?;
        std::fs::set_permissions(sys::p(&tmp), std::fs::Permissions::from_mode(0o644)).map_err(|e| io_err(e, &tmp))?;
        std::fs::rename(sys::p(&tmp), sys::p(CONF)).map_err(|e| io_err(e, CONF))
    }
}

// ---------- presets ----------
const PRESETS: [(&str, &str); 4] = [
    ("gaming", "PROFILE=performance\nFAN=on"),
    ("cool", "PROFILE=performance\nFAN=on\nCPUW=12\nCPUBURST=20\nCPUMAX=3400"),
    ("balanced", "PROFILE=balanced\nFAN=off\nCPUW=15\nCPUBURST=25\nCPUMAX=3900\nTURBO=on\nEPP=balance_power"),
    ("quiet", "PROFILE=power-saver\nFAN=off\nCPUW=8\nCPUBURST=15\nTURBO=off\nEPP=power"),
];
fn preset_dir() -> String {
    format!("{}/.config/power-tune/presets", sys::home())
}
fn preset_file(name: &str) -> Res<String> {
    let ok = !name.is_empty() && name.len() < 60 && name.chars().all(|c| c.is_alphanumeric() || " -_".contains(c));
    if !ok {
        return Err("a preset name may have letters, digits, spaces, - and _".into());
    }
    if name == "stock" || PRESETS.iter().any(|p| p.0 == name) {
        return Err("that is a built-in preset; pick another name".into());
    }
    Ok(format!("{}/{name}.conf", preset_dir()))
}
pub fn preset_names() -> Vec<String> {
    let mut own: Vec<String> = std::fs::read_dir(preset_dir()).into_iter().flatten().flatten()
        .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".conf")?.to_string())).collect();
    own.sort();
    PRESETS.iter().map(|p| p.0.to_string()).chain(["stock".into()]).chain(own).collect()
}
pub fn preset(name: &str) -> Res<Vec<Item>> {
    if name == "stock" {
        return Ok(stock());
    }
    if let Some(p) = PRESETS.iter().find(|p| p.0 == name) {
        return Ok(lines(p.1));
    }
    let f = preset_file(name)?;
    let items = lines(&std::fs::read_to_string(&f).map_err(|_| format!("no preset called {name}"))?);
    if items.is_empty() { Err(format!("{f} has no valid settings")) } else { Ok(items) }
}
pub fn save_preset(name: &str, s: &State) -> Res<()> {
    let f = preset_file(name)?;
    std::fs::create_dir_all(preset_dir()).map_err(|e| io_err(e, &preset_dir()))?;
    // which GPU draws is not part of a preset: it needs a reboot
    let t = text(s.iter().filter(|(k, _)| **k != "prime").filter_map(|(k, v)| Some((*k, (*v)?))));
    std::fs::write(&f, t).map_err(|e| io_err(e, &f))
}
pub fn delete_preset(name: &str) -> Res<()> {
    let f = preset_file(name)?;
    std::fs::remove_file(&f).map_err(|_| format!("no saved preset called {name}"))
}

// ---------- live values ----------
pub fn cpu_paths(key: &str) -> (Vec<String>, i64) {
    match key {
        "cpuw" => (vec![format!("{MSR}/constraint_0_power_limit_uw")], 1_000_000),
        "cpuburst" => (vec![format!("{MSR}/constraint_1_power_limit_uw")], 1_000_000),
        "window" => (vec![format!("{MSR}/constraint_0_time_window_us")], 1_000_000),
        _ => (list(CPUFREQ, "policy", &format!("scaling_{}_freq", &key[3..])), 1000),
    }
}
pub fn cpu_get(key: &str) -> Option<i64> {
    let (paths, unit) = cpu_paths(key);
    Some((read_num(paths.first()?)? as f64 / unit as f64).round_ties_even() as i64)
}

/// Value of a `name:   value` line in /proc/acpi/ibm/fan.
fn fan_line(name: &str) -> Option<String> {
    read("/proc/acpi/ibm/fan")?.lines().find_map(|l| Some(l.strip_prefix(name)?.strip_prefix(':')?.trim().to_string()))
}
pub fn fan_level() -> Option<Val> {
    if read("/sys/module/thinkpad_acpi/parameters/fan_control").as_deref() != Some("Y") {
        return None;
    }
    let l = fan_line("level")?;
    parse("fanlevel", if l == "disengaged" { "full-speed" } else { &l }).ok().map(|i| i.1)
}

/// Temperature of the kernel thermal zone with this name. Zone numbers can change between boots.
fn zone(name: &str) -> Option<i64> {
    let f = list("/sys/class/thermal", "thermal_zone", "type").into_iter().find(|f| read(f).as_deref() == Some(name))?;
    read_num(&format!("{}/temp", f.trim_end_matches("/type"))).map(|t| t / 1000)
}

#[derive(Default, Clone)]
pub struct Sample {
    pub gpu: Stats,
    pub cpu_temp: Option<i64>,
    /// SEN2, a slow sensor on the board; the firmware's cap seems to follow it
    pub board: Option<i64>,
    pub cpu_mhz: Option<i64>,
    /// the lowest clock limit in force
    pub cpu_top: Option<i64>,
    pub cap: Option<i64>,
    pub fwcap: Option<i64>,
    pub fan: Option<String>,
    pub level: Option<String>,
}
impl Sample {
    pub fn take(g: &Gpu) -> Sample {
        let watts = |d: &str| read_num(&format!("{d}/constraint_0_power_limit_uw")).map(|v| v / 1_000_000);
        let temp = |chip: &str| {
            let f = list("/sys/class/hwmon", "hwmon", "name").into_iter().find(|f| read(f).as_deref() == Some(chip))?;
            read_num(&format!("{}/temp1_input", f.trim_end_matches("/name"))).map(|t| t / 1000)
        };
        let pct = || Some(read_num(&format!("{CPUFREQ}/policy0/cpuinfo_max_freq"))? * read_num(&format!("{PSTATE}/max_perf_pct"))? / 100_000);
        Sample {
            gpu: g.stats(),
            cpu_temp: temp("coretemp").or_else(|| temp("thinkpad")),
            board: zone("SEN2"),
            cpu_mhz: list(CPUFREQ, "policy", "scaling_cur_freq").iter().filter_map(|p| read_num(p)).max().map(|v| v / 1000),
            cpu_top: [cpu_get("cpumax"), pct()].into_iter().flatten().min(),
            cap: [watts(MSR), watts(MMIO)].into_iter().flatten().min(),
            fwcap: watts(MMIO),
            fan: fan_line("speed"),
            level: fan_line("level"),
        }
    }
    pub fn lines(&self) -> [String; 3] {
        let g = &self.gpu;
        let f = |v: Option<i64>, u: &str| v.map_or("n/a".into(), |v| format!("{v}{u}"));
        let n = |v: Option<u32>| v.map(i64::from);
        let vram = g.vram.map_or("n/a".into(), |(used, all)| format!("{used}/{all} MB"));
        [
            format!("CPU {}   {} (at most {})   Power cap {} (firmware's {})", f(self.cpu_temp, " C"), f(self.cpu_mhz, " MHz"), f(self.cpu_top, ""), f(self.cap, " W"), f(self.fwcap, " W")),
            format!("GPU {} (limit {})   Core {}   Memory {}   Load {}   VRAM {vram}", f(n(g.temp), " C"), f(n(g.target), " C"), f(n(g.clock), " MHz"), f(n(g.mclock), " MHz"), f(n(g.util), "%")),
            format!("Board {}   GPU slowed by: {}   Fan {} RPM (level {})", f(self.board, " C"), throttle(g.why), self.fan.as_deref().unwrap_or("?"), self.level.as_deref().unwrap_or("?")),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_choices() {
        assert_eq!(parse("limit", "60"), Ok(("limit", N(60))));
        for d in &DEFS {
            if let Num(lo, hi, ..) = d.kind {
                assert!(parse(d.key, &lo.to_string()).is_ok() && parse(d.key, &hi.to_string()).is_ok());
                for bad in [(lo - 1).to_string(), (hi + 1).to_string(), "".into(), "1.5".into(), "x".into(), "99999999999999999999".into()] {
                    assert!(parse(d.key, &bad).is_err(), "{} {bad}", d.key);
                }
            } else {
                for bad in ["", "On", "auto\n", "7; rm", "0"] {
                    assert!(parse(d.key, bad).is_err(), "{} {bad}", d.key);
                }
            }
        }
        assert!(parse("x", "1").is_err());
    }

    #[test]
    fn stock_and_presets_are_valid() {
        for (k, v) in stock() {
            assert_eq!(parse(k, &v.to_string()), Ok((k, v)));
        }
        for (name, t) in PRESETS {
            assert_eq!(lines(t).len(), t.lines().count(), "{name}");
            assert_eq!(check_together(&lines(t)), Ok(()));
        }
    }

    #[test]
    fn reads_the_old_file() {
        let old = lines("# written by gpu-settings\nLIMIT=87\nCORE=0\nMEM=0\nBOOT=0\nCPUW=15\nCPUBURST=25\nCPUMIN=0\nCPUMAX=4000\n");
        assert_eq!(old, [("limit", N(87)), ("core", N(0)), ("mem", N(0)), ("boot", S("off")), ("cpuw", N(15)), ("cpuburst", N(25)), ("cpumax", N(4000))]);
    }

    #[test]
    fn preset_names_stay_in_their_folder() {
        for bad in ["", "../x", "a/b", ".hidden", "stock", "gaming"] {
            assert!(preset_file(bad).is_err(), "{bad}");
        }
        assert!(preset_file("my game 2").is_ok());
    }
}
