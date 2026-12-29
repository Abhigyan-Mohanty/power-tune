//! File, path and command access. POWER_TUNE_ROOT puts a fake tree in front of every system path for
//! tests; it is ignored for root, so it can never redirect the privileged copy.
use crate::Res;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, mpsc};
use std::time::Duration;

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

static FAKE: LazyLock<Option<String>> = LazyLock::new(|| if is_root() { None } else { std::env::var("POWER_TUNE_ROOT").ok().filter(|r| !r.is_empty()) });

pub fn need_root() -> Res<()> {
    if is_root() || FAKE.is_some() { Ok(()) } else { Err("needs root".into()) }
}

pub fn p(path: &str) -> String {
    format!("{}{path}", FAKE.as_deref().unwrap_or(""))
}

pub fn read(path: &str) -> Option<String> {
    std::fs::read(p(path)).ok().map(|b| String::from_utf8_lossy(&b).trim().to_string())
}

/// Only plain digits count as a number, as sysfs writes them.
pub fn read_num(path: &str) -> Option<i64> {
    read(path).filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

/// Entries of `dir` whose name starts with `prefix`, sorted, that also contain `file`. Paths have no fake root.
pub fn list(dir: &str, prefix: &str, file: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(p(dir)).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(prefix))
        .map(|n| format!("{dir}/{n}/{file}"))
        .filter(|f| Path::new(&p(f)).exists())
        .collect();
    v.sort();
    v
}

/// "[Errno 2] No such file or directory: 'name'"
pub fn io_err(e: std::io::Error, name: &str) -> String {
    let text = e.to_string();
    match e.raw_os_error() {
        Some(n) => format!("[Errno {n}] {}: '{name}'", text.split(" (os error").next().unwrap_or(&text)),
        None => format!("{text}: '{name}'"),
    }
}

pub fn write(path: &str, text: &str) -> Res<()> {
    std::fs::write(p(path), text).map_err(|e| io_err(e, path))
}

/// Exit code and stdout + stderr of a command that gets 15 seconds.
pub fn run(cmd: &[&str]) -> (i32, String) {
    let child = Command::new(cmd[0]).args(&cmd[1..]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (1, io_err(e, cmd[0])),
    };
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let pid = child.id() as i32;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err.read_to_end(&mut b);
            b
        });
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b.extend(t.join().unwrap_or_default());
        let _ = tx.send(b);
    });
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(b) => {
            let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
            (code, String::from_utf8_lossy(&b).trim().to_string())
        }
        Err(_) => {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            let _ = child.wait();
            (1, format!("Command '{}' timed out after 15 seconds", cmd.join(" ")))
        }
    }
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// ~/.local/bin first: a menu launch or sudo may not have it on PATH.
pub fn tool(name: &str) -> String {
    let own = format!("{}/.local/bin/{name}", home());
    if Path::new(&own).exists() {
        return own;
    }
    use std::os::unix::fs::PermissionsExt;
    std::env::var("PATH").unwrap_or_default().split(':').map(|d| format!("{d}/{name}"))
        .find(|f| std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
        .unwrap_or_else(|| name.into())
}
