//! `power-tune log`: one CSV row a second, plus a printed line whenever the firmware moves its cap. Needs no root.
use crate::Res;
use crate::model::{Sample, cpu_get};
use crate::nvml::{Gpu, throttle};
use crate::sys::{home, io_err, list, read, read_num};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// Local time as (for a file name, for a row).
fn now() -> (String, String) {
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        let s = libc::time(std::ptr::null_mut());
        libc::localtime_r(&s, &mut t);
    }
    let day = format!("{:04}-{:02}-{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday);
    let (h, m, s) = (t.tm_hour, t.tm_min, t.tm_sec);
    (format!("{day}_{h:02}-{m:02}-{s:02}"), format!("{day} {h:02}:{m:02}:{s:02}"))
}

fn text(v: Option<impl ToString>) -> String {
    v.map_or(String::new(), |v| v.to_string())
}

/// (column, file) of every kernel thermal zone and ThinkPad sensor, in millidegrees.
fn sensors() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = list("/sys/class/thermal", "thermal_zone", "type").iter()
        .filter_map(|f| Some((read(f)?.replace([' ', ','], "_"), format!("{}/temp", f.trim_end_matches("/type")))))
        .filter(|(n, _)| n != "SEN2" && n != "INT3400_Thermal") // SEN2 has its own column; the other is always 20
        .collect();
    if let Some(f) = list("/sys/class/hwmon", "hwmon", "name").iter().find(|f| read(f).as_deref() == Some("thinkpad")) {
        let dir = f.trim_end_matches("/name");
        v.extend((1..=8).map(|i| (format!("thinkpad{i}"), format!("{dir}/temp{i}_input"))).filter(|(_, f)| read_num(f).is_some()));
    }
    v
}

pub fn run(file: Option<&str>) -> Res<i32> {
    let path = match file {
        Some(f) => f.to_string(),
        None => {
            let dir = format!("{}/.local/share/power-tune/logs", home());
            std::fs::create_dir_all(&dir).map_err(|e| io_err(e, &dir))?;
            format!("{dir}/{}.csv", now().0)
        }
    };
    if Path::new(&path).exists() {
        return Err(format!("{path} already exists"));
    }
    let mut out: File = OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| io_err(e, &path))?;
    let g = Gpu::new();
    let extra = sensors();
    let mut head = "time,firmware_cap_w,your_cap_w,sen2_c,cpu_c,cpu_mhz,gpu_c,gpu_mhz,gpu_load,gpu_slowed_by,fan_rpm,fan_level,profile,charger".to_string();
    for (n, _) in &extra {
        head += &format!(",{n}_c");
    }
    writeln!(out, "{head}").map_err(|e| io_err(e, &path))?;
    println!("Logging to {path}\nOne row a second. Changes of the firmware's cap also show here. Ctrl+C stops; nothing is lost.");
    let (mut last, mut next): (Option<i64>, Instant) = (None, Instant::now());
    loop {
        let s = Sample::take(&g);
        let time = now().1;
        let mut row = [
            time.clone(), text(s.fwcap), text(cpu_get("cpuw")), text(s.board), text(s.cpu_temp), text(s.cpu_mhz), text(s.gpu.temp), text(s.gpu.clock),
            text(s.gpu.util), throttle(s.gpu.why).replace(", ", " + "), text(s.fan.clone()), text(s.level.clone()),
            text(read("/sys/firmware/acpi/platform_profile")), text(read("/sys/class/power_supply/AC/online")),
        ].join(",");
        for (_, f) in &extra {
            row += &format!(",{}", text(read_num(f).map(|t| t / 1000)));
        }
        writeln!(out, "{row}").map_err(|e| io_err(e, &path))?; // unbuffered, so Ctrl+C or a crash keeps every row
        if s.fwcap != last {
            let w = |v: Option<i64>| v.map_or("n/a".into(), |v| format!("{v} W"));
            let c = |v: Option<i64>| v.map_or("n/a".into(), |v| format!("{v} C"));
            let what = if last.is_none() { w(s.fwcap) } else { format!("{} -> {}", w(last), w(s.fwcap)) };
            println!("{time}  firmware's cap {what}   SEN2 {}   CPU {}   GPU {}", c(s.board), c(s.cpu_temp), c(s.gpu.temp.map(i64::from)));
            last = s.fwcap;
        }
        next += Duration::from_secs(1);
        match next.checked_duration_since(Instant::now()) {
            Some(d) => std::thread::sleep(d),
            None => next = Instant::now(), // was asleep or held up: no burst of rows to catch up
        }
    }
}
