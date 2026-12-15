mod download;
mod manifest;
mod ui;

use manifest::{Manifest, Res};
use std::path::{Path, PathBuf};
use ui::{bar, bold, paint, Card, Item, Screen};

static MANIFEST: &[u8] = include_bytes!("../assets/32.11.manifest");

const GIB: f64 = (1u64 << 30) as f64;
const WORKERS: usize = 16;
const BASE: &[&str] = &[
    "chunk0", "chunk10", "chunk10sm6", "chunk13", "chunk30", "chunk40", "chunk50", "chunk70", "chunk80", "chunk90",
    "chunk100",
];
const SKINS: &[&str] =
    &["chunk10ondemand", "chunk13ondemand", "chunk30ondemand", "chunk40ondemand", "chunk100ondemand"];
const USAGE: &str = "\
lithium client|gs --folder <folder> [--workers <1-64>] [--fr] [--only <text>]
lithium verify client|gs --folder <folder> [--fr] [--only <text>]
lithium list client|gs [--fr] [--only <text>]

Run it without arguments to open the menu.";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Client,
    Gs,
}

fn select(m: &Manifest, mode: Mode, fr: bool, only: &str) -> Vec<usize> {
    let wanted = |t: &str| BASE.contains(&t) || (mode == Mode::Client && SKINS.contains(&t)) || (fr && t == "chunk5");
    let only = only.to_lowercase();
    (0..m.files.len())
        .filter(|&i| {
            let f = &m.files[i];
            (f.tags.is_empty() || f.tags.iter().any(|t| wanted(t))) && f.name.to_lowercase().contains(&only)
        })
        .collect()
}

fn gib(m: &Manifest, files: &[usize]) -> f64 {
    files.iter().map(|&i| m.files[i].size).sum::<u64>() as f64 / GIB
}

fn mode_of(s: &str) -> Res<Mode> {
    match s {
        "client" => Ok(Mode::Client),
        "gs" => Ok(Mode::Gs),
        _ => Err(format!("unknown mode: {s}\n{USAGE}")),
    }
}

fn best_drive() -> Option<(char, u64, u64)> {
    ('C'..='Z')
        .filter_map(|c| download::disk_space(Path::new(&format!("{c}:\\"))).map(|(free, total)| (c, free, total)))
        .max_by_key(|d| d.1)
}

fn dashboard(light: f64, full: f64, drive: Option<(char, u64, u64)>) -> Vec<String> {
    let inner = ui::card_width(3).saturating_sub(4);
    let percent = |f: f64| format!("{:.0}%", f * 100.0);
    let ratio = light / full;
    let build = Card {
        title: "Build".into(),
        color: ui::CYAN,
        lines: vec![
            format!("{}  {}", bold("32.11", ui::TEXT), paint("CL-38202817", ui::DIM)),
            paint("BR, Creative, event, skins", ui::GREEN),
        ],
    };
    let size = Card {
        title: "Light size".into(),
        color: ui::ACCENT,
        lines: vec![
            format!("{} {}", bar(ratio, inner.saturating_sub(5)), bold(&percent(ratio), ui::TEXT)),
            format!("{} {}", bold(&format!("{light:.1} GiB"), ui::CYAN), paint(&format!("instead of {full:.1}"), ui::MUTED)),
        ],
    };
    let mut all = vec![build, size];
    if let Some((letter, free, total)) = drive {
        let used = 1.0 - free as f64 / total.max(1) as f64;
        let label = format!("{:.1} GiB", free as f64 / GIB);
        let color = if free as f64 / GIB > light { ui::GREEN } else { ui::YELLOW };
        all.push(Card {
            title: format!("Disk {letter}:"),
            color: ui::YELLOW,
            lines: vec![
                format!("{} {}", bar(used, inner.saturating_sub(5)), bold(&percent(used), ui::TEXT)),
                format!("{} {}", bold(&label, color), paint("free", ui::MUTED)),
            ],
        });
    }
    let mut lines = ui::logo();
    lines.extend(ui::cards(&all));
    lines.push(String::new());
    lines
}

fn item(icon: &'static str, color: ui::Color, label: &str, note: &str) -> Item {
    Item { icon, color, label: label.into(), note: note.into() }
}

fn menu(m: &Manifest) -> Res<()> {
    let screen = Screen::open().map_err(|e| download::io_text(&e))?;
    let size = |mode| gib(m, &select(m, mode, false, ""));
    let (client, gs) = (size(Mode::Client), size(Mode::Gs));
    let full = m.files.iter().map(|f| f.size).sum::<u64>() as f64 / GIB;
    loop {
        let drive = best_drive();
        let head = || dashboard(client, full, drive);
        let main = [
            item("↓", ui::CYAN, "Download client", &format!("{client:.1} GiB, everything you need to play")),
            item("≡", ui::CYAN, "Download game server", &format!("{gs:.1} GiB, without the on demand skin textures")),
            item("■", ui::ACCENT, "Verify a build", "check every file against the manifest"),
            item("×", ui::DIM, "Quit", ""),
        ];
        let Some(action) = screen.pick(&head, "What would you like to do?", &main).filter(|&a| a < 3) else {
            return Ok(());
        };
        let verify = action == 2;
        let mode = if verify {
            let kinds = [
                item("↓", ui::CYAN, "Client", &format!("{client:.1} GiB")),
                item("≡", ui::CYAN, "Game server", &format!("{gs:.1} GiB")),
            ];
            match screen.pick(&head, "Which build is it?", &kinds) {
                Some(0) => Mode::Client,
                Some(_) => Mode::Gs,
                None => continue,
            }
        } else if action == 0 {
            Mode::Client
        } else {
            Mode::Gs
        };
        let languages = [
            item("○", ui::DIM, "English only", "smallest download"),
            item("●", ui::CYAN, "English and French", "adds the French language pack, 17 MiB"),
        ];
        let title = if verify { "Which languages does it have?" } else { "Which languages?" };
        let Some(language) = screen.pick(&head, title, &languages) else { continue };
        let name = if mode == Mode::Client { "Fortnite-32.11" } else { "Fortnite-32.11-GS" };
        let start = drive.map_or(String::new(), |d| format!("{}:\\{name}", d.0));
        let label = if verify { "Build folder" } else { "Install folder" };
        let Some(folder) = screen.ask_folder(&head, label, &start) else { continue };

        let files = select(m, mode, language == 1, "");
        if verify {
            match download::verify(m, &folder, &files, Some(&screen)) {
                None => {}
                Some(bad) if bad.is_empty() => {
                    let body = [format!("{} files checked, all good.", files.len()), folder.display().to_string()];
                    screen.message("Build is fine", ui::GREEN, &body);
                }
                Some(bad) => screen.message("Missing or damaged files", ui::RED, &report(&bad)),
            }
            continue;
        }
        match download::download(m, &folder, &files, WORKERS, Some(&screen)) {
            Ok(()) => screen.message(
                "Download complete",
                ui::GREEN,
                &[format!("{} files, {:.2} GiB", files.len(), gib(m, &files)), folder.display().to_string()],
            ),
            Err(e) if e == download::STOPPED => screen.message(
                "Stopped",
                ui::YELLOW,
                &["Progress is saved. Pick the same folder again to resume.".into(), folder.display().to_string()],
            ),
            Err(e) => {
                let lines: Vec<String> = e.lines().map(String::from).collect();
                screen.message("Download failed", ui::RED, &lines);
            }
        }
    }
}

fn report(bad: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = bad.iter().take(10).cloned().collect();
    if bad.len() > 10 {
        lines.push(format!("and {} more", bad.len() - 10));
    }
    lines.push(String::new());
    lines.push("Delete the damaged ones, then download into the same folder to repair.".into());
    lines
}

fn run(args: Vec<String>) -> Res<()> {
    let m = manifest::parse(MANIFEST)?;
    if args.is_empty() {
        return if ui::interactive() { menu(&m) } else { Err(USAGE.into()) };
    }
    let (mut words, mut folder, mut workers, mut fr, mut only) = (Vec::new(), None, WORKERS, false, String::new());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or(format!("missing value after {a}"));
        match a.as_str() {
            "--folder" => folder = Some(PathBuf::from(value()?)),
            "--workers" => {
                let n = value()?.parse().ok().filter(|n| (1..=64).contains(n));
                workers = n.ok_or("--workers takes a number from 1 to 64")?;
            }
            "--only" => only = value()?,
            "--fr" => fr = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if a.starts_with('-') => return Err(format!("unknown option: {a}\n{USAGE}")),
            _ => words.push(a),
        }
    }

    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (command, mode) = match words[..] {
        [mode] => ("download", mode_of(mode)?),
        [command @ ("list" | "verify"), mode] => (command, mode_of(mode)?),
        _ => return Err(USAGE.into()),
    };
    let files = select(&m, mode, fr, &only);
    if files.is_empty() {
        return Err("no file matches".into());
    }
    if command == "list" {
        for &i in &files {
            println!("{:>12}  {}", m.files[i].size, m.files[i].name);
        }
        println!("{} files, {:.2} GiB", files.len(), gib(&m, &files));
        return Ok(());
    }
    let folder = folder.ok_or("--folder is required")?;
    if command == "verify" {
        let bad = download::verify(&m, &folder, &files, None).unwrap_or_default();
        if !bad.is_empty() {
            return Err(format!("{} missing or damaged files:\n  {}", bad.len(), report(&bad).join("\n  ")));
        }
        println!("{} files OK", files.len());
        return Ok(());
    }
    println!("{:.2} GiB to {}", gib(&m, &files), folder.display());
    let screen = if ui::interactive() { Screen::open().ok() } else { None };
    let result = download::download(&m, &folder, &files, workers, screen.as_ref());
    drop(screen);
    result?;
    println!("Done.");
    Ok(())
}

fn main() {
    ui::init();
    if let Err(e) = run(std::env::args().skip(1).collect()) {
        eprintln!("{}", paint(&e, ui::RED));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection() {
        let m = manifest::parse(MANIFEST).unwrap();
        assert_eq!(m.files.len(), 925);
        let client = select(&m, Mode::Client, false, "");
        let gs = select(&m, Mode::Gs, false, "");
        assert!((gib(&m, &client) - 48.26).abs() < 0.05, "{}", gib(&m, &client));
        assert!((gib(&m, &gs) - 41.28).abs() < 0.05, "{}", gib(&m, &gs));
        let has = |p: &str| client.iter().any(|&i| m.files[i].name.contains(p));
        assert!(has("pakchunk1005-") && has("pakchunk1024-") && has("pakchunk13-") && has("pakchunk100-"));
        assert!(!has("pakchunk60-") && !has("pakchunk11-") && !has("pakchunk40optional"));
    }

    #[test]
    fn damaged_input_is_refused() {
        assert!(manifest::parse(&MANIFEST[..MANIFEST.len() / 2]).is_err());
        assert!(manifest::unpack_chunk(&[0; 10], &[0; 20]).is_err());
    }
}
