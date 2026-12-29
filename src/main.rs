//! power-tune: CPU and GPU power, clocks and cooling in one place.
use power_tune::model::*;
use power_tune::nvml::Gpu;
use power_tune::user::{apply, changes, current, reset_items, summary};
use power_tune::{Res, gui, log, tui};
use std::io::{IsTerminal, Write};

const USAGE: &str = "power-tune: CPU and GPU power, clocks and cooling for this ThinkPad T14 / MX330

  power-tune                      open the window
  power-tune tui                  open the terminal UI
  power-tune status               print the current values
  power-tune log [FILE]           record temperatures and power caps every second until Ctrl+C
  power-tune set NAME VALUE ...   change one or more settings
  power-tune preset NAME          apply a preset (power-tune presets lists them)
  power-tune reset                stock values for everything except prime

";

fn confirm(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).is_ok() && matches!(s.trim_end_matches('\n'), "y" | "Y")
}

fn go(items: &[Item]) -> Res<i32> {
    if items.is_empty() {
        println!("Nothing to change.");
        return Ok(0);
    }
    check_together(items)?;
    let risks: Vec<&str> = items.iter().filter_map(|i| warning(i.0, i.1)).collect();
    if !risks.is_empty() && !confirm(&format!("{} Apply?", risks.join(" "))) {
        return Err("not applied".into());
    }
    let bad = apply(items, true);
    println!("{}", summary(items, &bad));
    Ok(!bad.is_empty() as i32)
}

fn run(a: &[&str]) -> Res<i32> {
    match a {
        [] if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) => return gui::run().map(|_| 0),
        [] | ["tui"] => {
            if !std::io::stdout().is_terminal() {
                return Err("needs a terminal; try: power-tune status".into());
            }
            return tui::run();
        }
        ["status"] => {
            let g = Gpu::new();
            println!("{}", Sample::take(&g).lines().join("\n"));
            let cur = current(&g);
            for d in &DEFS {
                println!("{:<11}{:<25}{}", d.key, d.label, show(d.key, &cur[d.key]));
            }
        }
        ["log"] => return log::run(None),
        ["log", file] if !file.starts_with('-') => return log::run(Some(file)),
        ["set", rest @ ..] if !rest.is_empty() && rest.len() % 2 == 0 => {
            return go(&rest.chunks(2).map(|c| parse(c[0], c[1])).collect::<Res<Vec<_>>>()?);
        }
        ["preset", name] => {
            let items = preset(name)?;
            return go(&changes(&current(&Gpu::new()), &items));
        }
        ["presets"] => println!("{}", preset_names().join("\n")),
        ["reset"] => return go(&reset_items(&current(&Gpu::new()))),
        _ => {
            print!("{USAGE}");
            for d in &DEFS {
                let range = match d.kind {
                    Kind::Num(lo, hi, _, unit) => format!("{lo} to {hi}{unit}"),
                    Kind::Pick(all) => all.join(" | "),
                };
                println!("  {:<10}{:<25}{range}", d.key, d.label);
            }
            return Ok(if matches!(a, ["-h" | "--help" | "help"]) { 0 } else { 2 });
        }
    }
    Ok(0)
}

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    std::process::exit(run(&args).unwrap_or_else(|e| {
        eprintln!("power-tune: {e}");
        1
    }));
}
