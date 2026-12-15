use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
    MouseEventKind,
};
use crossterm::{cursor, execute, terminal};
use std::io::{stdin, stdout, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

pub type Color = (u8, u8, u8);

const BRAND: [Color; 3] = [(0x7F, 0xD8, 0xFF), (0x7B, 0xA6, 0xF2), (0x73, 0x55, 0xDD)];
pub const PURPLE: Color = BRAND[2];
pub const ACCENT: Color = (0x9B, 0x84, 0xF0);
pub const CYAN: Color = BRAND[0];
pub const TEXT: Color = (0xE6, 0xE8, 0xF0);
pub const DIM: Color = (0x9A, 0xA0, 0xB4);
pub const MUTED: Color = (0x5C, 0x62, 0x74);
pub const LINE: Color = (0x33, 0x3A, 0x4D);
pub const GREEN: Color = (0x4A, 0xDE, 0x80);
pub const YELLOW: Color = (0xFB, 0xBF, 0x24);
pub const RED: Color = (0xF8, 0x71, 0x71);
const HIGHLIGHT: &str = "\x1b[48;2;32;27;56m";
const RESET: &str = "\x1b[0m";
const PARTIAL: [char; 7] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉'];

const L: [&str; 5] = ["██     ", "██     ", "██     ", "██     ", "███████"];
const I: [&str; 5] = ["██"; 5];
const T: [&str; 5] = ["████████", "   ██   ", "   ██   ", "   ██   ", "   ██   "];
const H: [&str; 5] = ["██   ██", "██   ██", "███████", "██   ██", "██   ██"];
const U: [&str; 5] = ["██    ██", "██    ██", "██    ██", "██    ██", " ██████ "];
const M: [&str; 5] = ["███    ███", "████  ████", "██ ████ ██", "██  ██  ██", "██      ██"];
const SMALL_I: [&str; 5] = ["██", "  ", "██", "██", "██"];

static COLORS: AtomicBool = AtomicBool::new(false);

pub fn init() {
    let on = stdout().is_terminal() && crossterm::ansi_support::supports_ansi();
    COLORS.store(on, SeqCst);
}

pub fn interactive() -> bool {
    COLORS.load(SeqCst) && stdin().is_terminal()
}

fn fg((r, g, b): Color) -> String {
    format!("\x1b[38;2;{r};{g};{b}m")
}

pub fn paint(text: &str, color: Color) -> String {
    if COLORS.load(SeqCst) {
        format!("{}{text}\x1b[39m", fg(color))
    } else {
        text.into()
    }
}

pub fn bold(text: &str, color: Color) -> String {
    if COLORS.load(SeqCst) {
        format!("\x1b[1m{}{text}\x1b[22;39m", fg(color))
    } else {
        text.into()
    }
}

fn blend(a: Color, b: Color, t: f64) -> Color {
    let mix = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t.clamp(0.0, 1.0)).round() as u8;
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

fn brand(t: f64) -> Color {
    if t < 0.5 {
        blend(BRAND[0], BRAND[1], t * 2.0)
    } else {
        blend(BRAND[1], BRAND[2], (t - 0.5) * 2.0)
    }
}

fn rule(symbol: &str, width: usize, strength: f64) -> String {
    let shade = |i: usize| blend((0x11, 0x13, 0x1C), brand(i as f64 / width.max(2) as f64), strength);
    (0..width).map(|i| paint(symbol, shade(i))).collect()
}

pub fn visible(s: &str) -> usize {
    let mut n = 0;
    let mut escape = false;
    for c in s.chars() {
        match (escape, c) {
            (true, c) => escape = !c.is_ascii_alphabetic(),
            (false, '\x1b') => escape = true,
            _ => n += 1,
        }
    }
    n
}

fn clip(s: &str, width: usize) -> String {
    let mut out = String::with_capacity(s.len());
    let mut n = 0;
    let mut escape = false;
    for c in s.chars() {
        if escape {
            escape = !c.is_ascii_alphabetic();
            out.push(c);
        } else if c == '\x1b' {
            escape = true;
            out.push(c);
        } else if n < width {
            n += 1;
            out.push(c);
        }
    }
    out
}

fn pad(s: &str, width: usize) -> String {
    let s = clip(s, width);
    let gap = width - visible(&s);
    s + &" ".repeat(gap)
}

pub fn tail(s: &str, width: usize) -> String {
    let n = s.chars().count();
    if n <= width {
        return s.into();
    }
    let kept: String = s.chars().skip(n - width.saturating_sub(1)).collect();
    format!("…{kept}")
}

pub fn bar(fraction: f64, width: usize) -> String {
    let exact = fraction.clamp(0.0, 1.0) * width as f64;
    let mut used = exact as usize;
    let shade = |i: usize| brand(i as f64 / width.max(2) as f64);
    let mut out: String = (0..used).map(|i| paint("█", shade(i))).collect();
    let rest = exact - used as f64;
    if used < width && rest > 0.12 {
        let part = PARTIAL[((rest * 7.0) as usize).min(6)];
        out += &paint(&part.to_string(), shade(used));
        used += 1;
    }
    out + &paint(&"━".repeat(width - used), LINE)
}

pub fn size() -> (usize, usize) {
    terminal::size().map_or((80, 25), |(w, h)| (w as usize, h as usize))
}

pub fn heading(title: &str) -> String {
    let used = title.chars().count() + 6;
    let line = size().0.min(110).saturating_sub(used + 1);
    format!("  {} {}  {}", bold("▌", PURPLE), bold(title, TEXT), rule("─", line, 0.3))
}

pub fn hint(text: &str) -> String {
    let keys: Vec<String> = text
        .split("   ")
        .map(|s| {
            let (key, rest) = s.split_once(' ').unwrap_or((s, ""));
            format!("{} {}", paint(key, DIM), paint(rest, MUTED))
        })
        .collect();
    format!("  {}", keys.join("  "))
}

pub fn logo() -> Vec<String> {
    let name = [L, I, T, H, I, U, M];
    let row = |glyphs: &[[&str; 5]], i: usize| glyphs.iter().map(|g| g[i]).collect::<Vec<_>>().join("  ");
    let width = row(&name, 0).chars().count();
    let version = concat!("v", env!("CARGO_PKG_VERSION"));
    let mut out = vec![String::new()];
    if size().0 > width + 18 {
        for i in 0..5 {
            let letters: String = row(&name, i)
                .chars()
                .enumerate()
                .map(|(x, c)| if c == ' ' { " ".into() } else { paint("█", brand(x as f64 / width as f64)) })
                .collect();
            out.push(format!("  {letters}     {}", paint(&row(&[L, SMALL_I], i), PURPLE)));
        }
        out.push(format!("  {}   {}", rule("━", width + 16 - version.len() - 3, 0.45), paint(version, PURPLE)));
    } else {
        out.push(format!("  {} {}  {}", bold("LITHIUM", CYAN), bold("Li", PURPLE), paint(version, MUTED)));
    }
    out.push(String::new());
    out.push(format!("  {}", paint("Made by Metix   ·   Fortnite 32.11, light build downloader", DIM)));
    out.push(String::new());
    out
}

pub struct Card {
    pub title: String,
    pub color: Color,
    pub lines: Vec<String>,
}

pub fn cards(all: &[Card]) -> Vec<String> {
    let count = all.len().max(1);
    let width = card_width(count);
    let height = all.iter().map(|c| c.lines.len()).max().unwrap_or(0);
    let side = paint("│", LINE);
    let join = |parts: Vec<String>| format!("  {}", parts.join("  "));
    let mut out = vec![join(
        all.iter()
            .map(|c| {
                let rest = width.saturating_sub(c.title.chars().count() + 5);
                let end = paint(&format!("{}╮", "─".repeat(rest)), LINE);
                format!("{} {} {end}", paint("╭─", LINE), bold(&c.title, c.color))
            })
            .collect(),
    )];
    for i in 0..height {
        let cell = |c: &Card| pad(c.lines.get(i).map_or("", String::as_str), width - 4);
        out.push(join(all.iter().map(|c| format!("{side} {} {side}", cell(c))).collect()));
    }
    out.push(join(all.iter().map(|_| paint(&format!("╰{}╯", "─".repeat(width - 2)), LINE)).collect()));
    out
}

pub fn card_width(count: usize) -> usize {
    let total = size().0.min(110).saturating_sub(3);
    (total.saturating_sub(2 * (count - 1)) / count).max(16)
}

pub struct Item {
    pub icon: &'static str,
    pub color: Color,
    pub label: String,
    pub note: String,
}

pub struct Screen;

impl Screen {
    pub fn open() -> std::io::Result<Screen> {
        terminal::enable_raw_mode()?;
        let screen = Screen;
        execute!(
            stdout(),
            terminal::EnterAlternateScreen,
            terminal::SetTitle("Lithium"),
            cursor::Hide,
            EnableMouseCapture
        )?;
        Ok(screen)
    }

    pub fn draw(&self, lines: &[String]) {
        let (width, height) = size();
        let mut out = String::from("\x1b[?2026h\x1b[H");
        for (i, line) in lines.iter().take(height).enumerate() {
            if i > 0 {
                out += "\r\n";
            }
            out += &clip(line, width.saturating_sub(1));
            out += RESET;
            out += "\x1b[K";
        }
        out += "\x1b[J\x1b[?2026l";
        let mut o = stdout().lock();
        let _ = o.write_all(out.as_bytes()).and_then(|_| o.flush());
    }

    pub fn pick(&self, head: &dyn Fn() -> Vec<String>, title: &str, items: &[Item]) -> Option<usize> {
        let label = items.iter().map(|i| i.label.chars().count()).max().unwrap_or(0);
        let mut at = 0;
        loop {
            let mut lines = head();
            lines.extend([heading(title), String::new()]);
            let first = lines.len();
            let width = size().0.saturating_sub(4);
            for (i, item) in items.iter().enumerate() {
                let name = format!("{:<label$}", item.label);
                let icon = paint(item.icon, item.color);
                lines.push(if i == at {
                    let row = format!(" {} {icon} {}   {}", bold("❯", ACCENT), bold(&name, TEXT), paint(&item.note, DIM));
                    format!("  {HIGHLIGHT}{}", pad(&row, width))
                } else {
                    format!("     {icon} {}   {}", paint(&name, DIM), paint(&item.note, MUTED))
                });
            }
            lines.extend([String::new(), hint("↑↓ or scroll   tab ends   ⏎ or click   esc back")]);
            self.draw(&lines);
            let last = items.len() - 1;
            match event::read().ok()? {
                Event::Key(k) if pressed(&k) => match k.code {
                    KeyCode::Up => at = if at == 0 { last } else { at - 1 },
                    KeyCode::Down => at = if at == last { 0 } else { at + 1 },
                    KeyCode::Tab => at = if at == last { 0 } else { last },
                    KeyCode::Home => at = 0,
                    KeyCode::End => at = last,
                    KeyCode::Enter => return Some(at),
                    KeyCode::Esc => return None,
                    _ if ctrl_c(&k) => return None,
                    _ => {}
                },
                Event::Mouse(e) => match e.kind {
                    MouseEventKind::ScrollUp => at = at.saturating_sub(1),
                    MouseEventKind::ScrollDown => at = (at + 1).min(last),
                    MouseEventKind::Down(MouseButton::Left) => {
                        let row = e.row as usize;
                        if (first..first + items.len()).contains(&row) {
                            return Some(row - first);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    pub fn ask_folder(&self, head: &dyn Fn() -> Vec<String>, label: &str, initial: &str) -> Option<PathBuf> {
        let mut text = initial.to_string();
        let mut selected = !text.is_empty();
        let mut error = "";
        let mut matches: (Vec<String>, usize) = (Vec::new(), 0);
        loop {
            let mut lines = head();
            let shown = tail(&text, size().0.saturating_sub(8));
            let field = if selected {
                format!("{HIGHLIGHT}{}{RESET}", bold(&shown, TEXT))
            } else {
                format!("{}{}", paint(&shown, TEXT), paint("█", ACCENT))
            };
            lines.push(format!("  {} {}", bold("?", ACCENT), bold(label, TEXT)));
            lines.push(format!("  {} {field}", paint("│", ACCENT)));
            lines.push(if !error.is_empty() {
                format!("    {}", paint(error, RED))
            } else if selected {
                format!("    {}", paint("type, paste or drag a folder here to change it", CYAN))
            } else {
                String::new()
            });
            lines.push(hint("tab completes   ⏎ confirm   esc back"));
            self.draw(&lines);
            let Event::Key(k) = event::read().ok()? else { continue };
            if !pressed(&k) {
                continue;
            }
            error = "";
            let completing = k.code == KeyCode::Tab;
            match k.code {
                KeyCode::Esc => return None,
                _ if ctrl_c(&k) => return None,
                KeyCode::Enter => {
                    let path = PathBuf::from(text.trim().trim_matches('"'));
                    if path.is_absolute() {
                        return Some(path);
                    }
                    error = "Type a full path, like D:\\Fortnite-32.11";
                }
                KeyCode::Backspace => {
                    if selected {
                        text.clear();
                    } else {
                        text.pop();
                    }
                    selected = false;
                }
                KeyCode::Tab => {
                    if matches.0.is_empty() {
                        matches = (folders(&text), 0);
                    } else {
                        matches.1 = (matches.1 + 1) % matches.0.len();
                    }
                    if let Some(found) = matches.0.get(matches.1) {
                        text = found.clone();
                        selected = false;
                    }
                }
                KeyCode::Char(c) => {
                    let mods = k.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT);
                    if mods != KeyModifiers::CONTROL {
                        if selected {
                            text.clear();
                        }
                        selected = false;
                        text.push(c);
                    }
                }
                _ => selected = false,
            }
            if !completing {
                matches.0.clear();
            }
        }
    }

    pub fn stop_requested(&self) -> bool {
        while event::poll(Duration::ZERO).unwrap_or(false) {
            match event::read() {
                Ok(Event::Key(k)) if pressed(&k) && ctrl_c(&k) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    pub fn message(&self, title: &str, color: Color, body: &[String]) {
        loop {
            let mut lines = logo();
            let width = size().0.min(110).saturating_sub(7);
            let wrapped = body.iter().flat_map(|l| wrap(l, width)).collect();
            lines.extend(cards(&[Card { title: title.into(), color, lines: wrapped }]));
            lines.extend([String::new(), hint("⏎ back")]);
            self.draw(&lines);
            match event::read() {
                Ok(Event::Key(k)) if pressed(&k) && (matches!(k.code, KeyCode::Enter | KeyCode::Esc) || ctrl_c(&k)) => {
                    return
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(stdout(), DisableMouseCapture, cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

fn pressed(k: &KeyEvent) -> bool {
    k.kind != KeyEventKind::Release
}

fn ctrl_c(k: &KeyEvent) -> bool {
    k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL)
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    chars.chunks(width.max(1)).map(|c| paint(&c.iter().collect::<String>(), TEXT)).collect()
}

fn folders(text: &str) -> Vec<String> {
    let path = Path::new(text);
    let (parent, prefix) = if text.ends_with(['\\', '/']) {
        (path, String::new())
    } else {
        let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase());
        (path.parent().unwrap_or(path), name.unwrap_or_default())
    };
    let Ok(entries) = std::fs::read_dir(parent) else { return Vec::new() };
    let mut found: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.file_name().to_string_lossy().to_lowercase().starts_with(&prefix))
        .map(|e| e.path().display().to_string())
        .collect();
    found.sort_by_key(|f| f.to_lowercase());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_ignore_colors() {
        let s = format!("{}ab\x1b[39mcd", fg(CYAN));
        assert_eq!(visible(&s), 4);
        assert_eq!(visible(&clip(&s, 3)), 3);
        assert_eq!(visible(&pad(&s, 9)), 9);
        assert_eq!(visible(&bar(0.437, 20)), 20);
        assert_eq!(tail("abcdef", 4), "…def");
    }
}
