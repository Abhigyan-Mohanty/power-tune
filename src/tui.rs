//! The terminal UI.
use crate::Res;
use crate::model::*;
use crate::nvml::Gpu;
use crate::user::{INTERRUPTED, apply, changes, current, reset_items, summary};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::style::{Attribute, Color, Print, SetAttribute, SetForegroundColor};
use crossterm::{cursor, execute, queue, terminal};
use std::io::{Write, stdout};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Default)]
struct Style {
    color: Option<Color>,
    bold: bool,
    dim: bool,
    reverse: bool,
}
const fn color(c: Color) -> Style {
    Style { color: Some(c), bold: false, dim: false, reverse: false }
}
const PLAIN: Style = Style { color: None, bold: false, dim: false, reverse: false };
const DIM: Style = Style { dim: true, ..PLAIN };
const OK: Style = color(Color::DarkGreen);
const WARN: Style = color(Color::DarkYellow);
const BAD: Style = color(Color::DarkRed);
const HEAD: Style = Style { bold: true, ..color(Color::DarkCyan) };

/// A character grid; only the cells that differ from the last frame are sent to the terminal.
struct Screen {
    w: usize,
    h: usize,
    cells: Vec<(char, Style)>,
    shown: Vec<(char, Style)>,
}
impl Screen {
    fn new() -> Screen {
        Screen { w: 0, h: 0, cells: vec![], shown: vec![] }
    }
    fn begin(&mut self) {
        let (w, h) = terminal::size().unwrap_or((80, 24));
        if (w as usize, h as usize) != (self.w, self.h) {
            (self.w, self.h) = (w as usize, h as usize);
            self.shown.clear();
        }
        self.cells = vec![(' ', PLAIN); self.w * self.h];
    }
    fn put(&mut self, y: usize, x: usize, text: &str, style: Style) {
        if y < self.h {
            for (i, ch) in text.chars().enumerate().take_while(|(i, _)| x + i + 1 < self.w) {
                self.cells[y * self.w + x + i] = (ch, style);
            }
        }
    }
    fn end(&mut self) -> std::io::Result<()> {
        let mut o = std::io::BufWriter::new(stdout().lock());
        if self.shown.len() != self.cells.len() {
            queue!(o, SetAttribute(Attribute::Reset), terminal::Clear(terminal::ClearType::All))?;
            self.shown = vec![(' ', PLAIN); self.cells.len()];
        }
        let (mut at, mut style) = (usize::MAX, None);
        for (i, cell) in self.cells.iter().enumerate() {
            if *cell == self.shown[i] {
                continue;
            }
            if at != i || i % self.w == 0 {
                queue!(o, cursor::MoveTo((i % self.w) as u16, (i / self.w) as u16))?;
            }
            if style != Some(cell.1) {
                let s = cell.1;
                queue!(o, SetAttribute(Attribute::Reset))?;
                for (on, a) in [(s.bold, Attribute::Bold), (s.dim, Attribute::Dim), (s.reverse, Attribute::Reverse)] {
                    if on {
                        queue!(o, SetAttribute(a))?;
                    }
                }
                if let Some(c) = s.color {
                    queue!(o, SetForegroundColor(c))?;
                }
                style = Some(s);
            }
            queue!(o, Print(cell.0))?;
            at = i + 1;
        }
        std::mem::swap(&mut self.shown, &mut self.cells);
        o.flush()
    }
}

fn enter() -> std::io::Result<()> {
    terminal::enable_raw_mode()?;
    execute!(stdout(), terminal::EnterAlternateScreen, cursor::Hide)
}
fn leave() {
    let _ = execute!(stdout(), SetAttribute(Attribute::Reset), cursor::Show, terminal::LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
}

extern "C" fn on_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}
fn on_sigint(handler: libc::sighandler_t) {
    unsafe {
        // SA_RESTART: a Ctrl+C meant for sudo must not break this program's wait for it
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = handler;
        a.sa_flags = libc::SA_RESTART;
        libc::sigaction(libc::SIGINT, &a, std::ptr::null_mut());
    }
}

struct Ui {
    g: Arc<Gpu>,
    scr: Screen,
    cur: State,
    want: State,
    sel: usize,
    top: usize,
    preset: usize,
    msg: String,
    mcol: Style,
}

enum Key {
    None,
    Interrupt,
    Code(KeyCode),
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for word in text.split_whitespace() {
        let line = out.last_mut().unwrap();
        if !line.is_empty() && line.len() + word.len() + 1 > width {
            out.push(word.into());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    out
}

impl Ui {
    fn todo(&self) -> Vec<Item> {
        let want: Vec<Item> = self.want.iter().filter_map(|(k, v)| Some((*k, (*v)?))).collect();
        changes(&self.cur, &want)
    }

    fn draw(&mut self, prompt: Option<&str>) -> std::io::Result<()> {
        let s = Sample::take(&self.g);
        let n = self.todo().len();
        let scr = &mut self.scr;
        scr.begin();
        let (w, h) = (scr.w, scr.h);
        let width = w.saturating_sub(3).min(100);
        let foot = match prompt {
            Some(q) => wrap(&format!("{q}  [y/N]"), width),
            None if !self.msg.is_empty() => wrap(&self.msg, width),
            None if n > 0 => vec![format!("{n} change{} not applied yet. Enter applies.", if n == 1 { "" } else { "s" })],
            None => vec![],
        };
        let help = wrap(DEFS[self.sel].help, width);
        scr.put(0, 1, "power-tune", HEAD);
        scr.put(0, 13, "ThinkPad T14 / MX330", DIM);
        for (i, l) in s.lines().iter().enumerate() {
            let hot = i == 0 && s.cpu_temp.unwrap_or(0) >= 90 || i == 1 && s.gpu.temp.unwrap_or(0) >= 80;
            let slowed = i == 2 && !l.contains("by: none");
            scr.put(1 + i, 1, l, if hot { BAD } else if slowed { WARN } else { PLAIN });
        }
        // the list scrolls in a small window, so the help, the question and the keys always fit
        let room = h.saturating_sub(5 + help.len() + foot.len() + 3).clamp(1, DEFS.len());
        self.top = self.top.clamp((self.sel + 1).saturating_sub(room), self.sel).min(DEFS.len() - room);
        for (i, r) in DEFS.iter().enumerate().skip(self.top).take(room) {
            let (cur, want, y) = (&self.cur[r.key], &self.want[r.key], 5 + i - self.top);
            let changed = want != cur;
            let style = Style { reverse: i == self.sel, ..if changed { WARN } else { PLAIN } };
            let mark = if i == self.sel { '>' } else { ' ' };
            scr.put(y, 1, &format!("{mark} {:<24}< {:^19} >", r.label, show(r.key, want)), style);
            if changed {
                scr.put(y, 54, &format!("now {}", show(r.key, cur)), WARN);
            } else if r.key == "limit" && s.gpu.target.is_some_and(|t| *cur != Some(Val::N(t as i64))) {
                scr.put(y, 54, "reboot to activate", WARN);
            }
        }
        let mut y = 6 + room;
        for l in help {
            scr.put(y, 1, &l, DIM);
            y += 1;
        }
        for l in foot {
            scr.put(y, 1, &l, if prompt.is_some() { Style { bold: true, ..BAD } } else if self.msg.is_empty() { WARN } else { self.mcol });
            y += 1;
        }
        scr.put(h.saturating_sub(1), 1, "Up/Down  Left/Right change  Enter apply  p preset  u undo  r stock  q quit", DIM);
        scr.end()
    }

    /// Waits up to a second; None also for events that only need a redraw.
    fn key(&mut self) -> std::io::Result<Key> {
        if !event::poll(Duration::from_secs(1))? {
            return Ok(Key::None);
        }
        let Event::Key(k) = event::read()? else { return Ok(Key::None) };
        if k.kind == KeyEventKind::Release {
            return Ok(Key::None);
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            match k.code {
                KeyCode::Char('c') => return Ok(Key::Interrupt),
                KeyCode::Char('j' | 'm') => return Ok(Key::Code(KeyCode::Enter)),
                KeyCode::Char('z') => {
                    leave();
                    unsafe { libc::raise(libc::SIGTSTP) };
                    enter()?;
                    self.scr.shown.clear();
                    return Ok(Key::None);
                }
                _ => return Ok(Key::Code(KeyCode::Null)),
            }
        }
        Ok(Key::Code(k.code))
    }

    /// None = Ctrl+C.
    fn ask(&mut self, q: &str) -> std::io::Result<Option<bool>> {
        loop {
            self.draw(Some(q))?;
            match self.key()? {
                Key::None => {}
                Key::Interrupt => return Ok(None),
                Key::Code(c) => return Ok(Some(matches!(c, KeyCode::Char('y' | 'Y')))),
            }
        }
    }

    /// Takes over new values, keeping edits that were not applied yet.
    fn merge(&mut self, new: State, done: &[(&'static str, Val)]) {
        for (k, v) in &new {
            if self.want[k] == self.cur[k] || done.iter().any(|d| d.0 == *k) {
                self.want.insert(k, v.clone());
            }
        }
        self.cur = new;
    }

    /// Asks about the risks of the changes, applies them, and reads the result. False = Ctrl+C.
    fn go(&mut self, items: &[Item], question: Option<&str>) -> std::io::Result<bool> {
        let mut q: Vec<&str> = question.into_iter().collect();
        q.extend(items.iter().filter_map(|i| warning(i.0, i.1)));
        if !q.is_empty() {
            match self.ask(&format!("{} Apply?", q.join(" ")))? {
                None => return Ok(false),
                Some(true) => {}
                Some(false) => {
                    (self.msg, self.mcol) = ("Not applied.".into(), WARN);
                    return Ok(true);
                }
            }
        }
        leave();
        INTERRUPTED.store(false, Ordering::Relaxed);
        on_sigint(on_interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t);
        println!("power-tune: applying {}", items.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "));
        let bad = apply(items, true);
        on_sigint(libc::SIG_DFL);
        enter()?;
        self.scr.shown.clear();
        while event::poll(Duration::ZERO)? {
            event::read()?;
        }
        let new = current(&self.g);
        self.merge(new, items);
        (self.msg, self.mcol) = (summary(items, &bad), if bad.is_empty() { OK } else { BAD });
        Ok(true)
    }

    fn change(&mut self, up: bool) {
        let r = &DEFS[self.sel];
        let Some(now) = self.want[r.key] else { return };
        self.msg.clear();
        let new = match (now, &r.kind) {
            (Val::N(n), Kind::Num(lo, hi, step, _)) => Val::N((n + if up { *step } else { -step }).clamp(*lo, *hi)),
            (_, Kind::Pick(o)) => {
                let at = o.iter().position(|c| now == Val::S(c));
                Val::S(at.map_or(o[0], |i| o[(i + if up { 1 } else { o.len() - 1 }) % o.len()]))
            }
            _ => return,
        };
        self.want.insert(r.key, Some(new));
    }

    /// Fills in the next preset; nothing is applied yet.
    fn next_preset(&mut self) {
        let names = preset_names();
        let name = &names[self.preset % names.len()];
        self.preset += 1;
        self.want = self.cur.clone();
        (self.msg, self.mcol) = match preset(name) {
            Ok(items) => {
                for (k, v) in changes(&self.cur, &items) {
                    self.want.insert(k, Some(v));
                }
                (format!("Preset {name}: {} change(s) filled in. Enter applies, p = next preset, u = undo.", self.todo().len()), WARN)
            }
            Err(e) => (e, BAD),
        };
    }

    fn main_loop(&mut self) -> std::io::Result<i32> {
        // values are refreshed every 5 s in the background, so the slow commands never hold up the keyboard
        let (tx, rx) = mpsc::channel::<(u32, State)>();
        let (mut round, mut busy, mut tick) = (0u32, false, Instant::now());
        loop {
            while let Ok((r, new)) = rx.try_recv() {
                busy = false;
                if r == round {
                    self.merge(new, &[]); // an older round was read before the last change
                }
            }
            if !busy && tick.elapsed() > Duration::from_secs(5) {
                (busy, tick) = (true, Instant::now());
                let (tx, g) = (tx.clone(), self.g.clone());
                std::thread::spawn(move || tx.send((round, current(&g))));
            }
            self.draw(None)?;
            let code = match self.key()? {
                Key::None => continue,
                Key::Interrupt => return Ok(130),
                Key::Code(c) => c,
            };
            let work = match code {
                KeyCode::Char('q') | KeyCode::Esc => return Ok(0),
                KeyCode::Enter => Some((self.todo(), None)).filter(|t| !t.0.is_empty()),
                KeyCode::Char('r') => Some((reset_items(&self.cur), Some("Put back stock settings, including the 57 C limit?"))),
                _ => None,
            };
            match code {
                KeyCode::Up | KeyCode::Char('k') => self.sel = (self.sel + DEFS.len() - 1) % DEFS.len(),
                KeyCode::Down | KeyCode::Char('j') => self.sel = (self.sel + 1) % DEFS.len(),
                KeyCode::Left | KeyCode::Char('h') => self.change(false),
                KeyCode::Right | KeyCode::Char('l') => self.change(true),
                KeyCode::Char('p') => self.next_preset(),
                KeyCode::Char('u') => {
                    self.want = self.cur.clone();
                    self.msg.clear();
                }
                _ => {}
            }
            if let Some((items, question)) = work {
                if items.is_empty() {
                    (self.msg, self.mcol) = ("Already at stock settings.".into(), OK);
                    continue;
                }
                round += 1;
                if !self.go(&items, question)? {
                    return Ok(130);
                }
                tick = Instant::now();
            }
        }
    }
}

pub fn run() -> Res<i32> {
    let g = Arc::new(Gpu::new());
    let cur = current(&g);
    let mut ui = Ui { msg: g.err.clone(), mcol: BAD, g, scr: Screen::new(), want: cur.clone(), cur, sel: 0, top: 0, preset: 0 };
    let res = enter().and_then(|_| ui.main_loop());
    leave();
    res.map_err(|e| e.to_string())
}
