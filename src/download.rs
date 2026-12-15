use crate::manifest::{unpack_chunk, FileEntry, Manifest, Res};
use crate::ui::{self, bold, paint, Screen};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::{ffi::OsStrExt, fs::{FileExt, OpenOptionsExt}};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MIRRORS: [&str; 4] = [
    "https://epicgames-download1.akamaized.net/Builds/Fortnite/CloudDir",
    "https://download.epicgames.com/Builds/Fortnite/CloudDir",
    "https://fastly-download.epicgames.com/Builds/Fortnite/CloudDir",
    "https://cloudflare.epicgamescdn.com/Builds/Fortnite/CloudDir",
];
const STATE_DIR: &str = ".lithium";
const GIB: f64 = (1u64 << 30) as f64;
const MIB: f64 = (1u64 << 20) as f64;
pub const STOPPED: &str = "Stopped, progress is saved";

pub fn io_text(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(32) => "in use by another program, maybe another Lithium".into(),
        Some(code) => format!("{} (os error {code})", e.kind()),
        None => e.to_string(),
    }
}

fn final_path(root: &Path, f: &FileEntry) -> PathBuf {
    root.join(f.name.replace('/', "\\"))
}

fn part_path(root: &Path, f: &FileEntry) -> PathBuf {
    let mut p = final_path(root, f).into_os_string();
    p.push(".part");
    p.into()
}

fn size_of(p: &Path) -> Option<u64> {
    fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len())
}

fn hash_file(p: &Path, tick: &mut dyn FnMut(u64) -> bool) -> std::io::Result<[u8; 20]> {
    let mut f = File::open(p)?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 4 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(h.finalize().into());
        }
        h.update(&buf[..n]);
        if !tick(n as u64) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
    }
}

pub fn disk_space(p: &Path) -> Option<(u64, u64)> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let w: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    let (mut avail, mut total) = (0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, std::ptr::null_mut()) };
    (ok != 0).then_some((avail, total))
}

struct Target {
    slot: usize,
    part: usize,
}

struct Slot {
    file: usize,
    handle: Mutex<Option<Arc<File>>>,
    left: AtomicUsize,
}

struct Plan {
    slots: Vec<Slot>,
    jobs: Vec<(usize, Vec<Target>)>,
    todo: u64,
    disk: u64,
}

fn read_journal(path: &Path) -> std::io::Result<HashSet<(u32, u32)>> {
    let num = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
    match fs::read(path) {
        Ok(b) => Ok(b.chunks_exact(8).map(|c| (num(&c[..4]), num(&c[4..]))).collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashSet::new()),
        Err(e) => Err(e),
    }
}

fn make_plan(m: &Manifest, root: &Path, selected: &[usize], done: &mut HashSet<(u32, u32)>) -> Plan {
    let mut plan = Plan { slots: Vec::new(), jobs: Vec::new(), todo: 0, disk: 0 };
    let mut job_of: HashMap<usize, usize> = HashMap::new();
    let mut keep = HashSet::new();
    for &fi in selected {
        let f = &m.files[fi];
        if size_of(&final_path(root, f)) == Some(f.size) {
            continue;
        }
        let resumable = size_of(&part_path(root, f)) == Some(f.size);
        if !resumable {
            plan.disk += f.size;
        }
        let slot = plan.slots.len();
        let mut left = 0;
        for (pi, p) in f.parts.iter().enumerate() {
            let key = (fi as u32, pi as u32);
            if resumable && done.contains(&key) {
                keep.insert(key);
                continue;
            }
            left += 1;
            plan.todo += p.size as u64;
            let job = *job_of.entry(p.chunk).or_insert_with(|| {
                plan.jobs.push((p.chunk, Vec::new()));
                plan.jobs.len() - 1
            });
            plan.jobs[job].1.push(Target { slot, part: pi });
        }
        plan.slots.push(Slot { file: fi, handle: Mutex::new(None), left: AtomicUsize::new(left) });
    }
    *done = keep;
    plan
}

enum Fetch {
    Gone,
    Failed(String),
    Stopped,
}

struct Ctx<'a> {
    m: &'a Manifest,
    root: &'a Path,
    plan: &'a Plan,
    agent: ureq::Agent,
    journal: Mutex<File>,
    next: AtomicUsize,
    written: AtomicU64,
    network: AtomicU64,
    chunks: AtomicUsize,
    files: AtomicUsize,
    current: AtomicUsize,
    active: AtomicUsize,
    offline: AtomicBool,
    stop: AtomicBool,
    fatal: Mutex<Option<String>>,
    errors: Mutex<Vec<String>>,
}

impl Ctx<'_> {
    fn fail(&self, message: String) {
        self.fatal.lock().unwrap().get_or_insert(message);
        self.stop.store(true, SeqCst);
    }

    fn pause(&self, seconds: u64) {
        for _ in 0..seconds * 10 {
            if self.stop.load(SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn fetch(&self, chunk: usize, seed: usize) -> Result<Vec<u8>, Fetch> {
        let c = &self.m.chunks[chunk];
        let mut gone = [false; MIRRORS.len()];
        let (mut failures, mut turn, mut wait) = (0, seed, 1);
        let mut last = String::new();
        while failures < 10 {
            if self.stop.load(SeqCst) {
                return Err(Fetch::Stopped);
            }
            if gone.iter().all(|g| *g) {
                return Err(Fetch::Gone);
            }
            let i = turn % MIRRORS.len();
            turn += 1;
            if gone[i] {
                continue;
            }
            match self.agent.get(&format!("{}/{}", MIRRORS[i], c.path)).call() {
                Ok(resp) => {
                    self.offline.store(false, SeqCst);
                    let mut raw = Vec::with_capacity(c.compressed as usize);
                    let read = resp.into_reader().take(64 << 20).read_to_end(&mut raw);
                    match read.map_err(|e| io_text(&e)).and_then(|_| unpack_chunk(&raw, &c.sha)) {
                        Ok(data) => {
                            self.network.fetch_add(raw.len() as u64, SeqCst);
                            return Ok(data);
                        }
                        Err(e) => last = e,
                    }
                    failures += 1;
                }
                Err(ureq::Error::Status(403 | 404 | 410, _)) => {
                    gone[i] = true;
                    continue;
                }
                Err(ureq::Error::Status(code, _)) => {
                    last = format!("HTTP {code}");
                    failures += 1;
                }
                Err(ureq::Error::Transport(_)) => self.offline.store(true, SeqCst),
            }
            self.pause(wait);
            wait = (wait * 2).min(15);
        }
        Err(Fetch::Failed(last))
    }

    fn handle(&self, slot: &Slot) -> std::io::Result<Arc<File>> {
        let mut h = slot.handle.lock().unwrap();
        if let Some(f) = &*h {
            return Ok(f.clone());
        }
        let entry = &self.m.files[slot.file];
        let path = part_path(self.root, entry);
        fs::create_dir_all(path.parent().unwrap())?;
        let f = OpenOptions::new().create(true).truncate(false).write(true).open(&path)?;
        f.set_len(entry.size)?;
        let f = Arc::new(f);
        *h = Some(f.clone());
        Ok(f)
    }

    fn write(&self, targets: &[Target], data: &[u8]) -> Res<()> {
        for t in targets {
            let slot = &self.plan.slots[t.slot];
            let entry = &self.m.files[slot.file];
            let p = &entry.parts[t.part];
            let from = p.chunk_offset as usize;
            let mut bytes =
                data.get(from..from + p.size as usize).ok_or_else(|| format!("{}: chunk too short", entry.name))?;
            let io = |e: std::io::Error| format!("{}: {}", entry.name, io_text(&e));
            let file = self.handle(slot).map_err(io)?;
            let mut at = p.file_offset;
            while !bytes.is_empty() {
                let n = file.seek_write(bytes, at).map_err(io)?;
                if n == 0 {
                    return Err(format!("{}: cannot write", entry.name));
                }
                at += n as u64;
                bytes = &bytes[n..];
            }
            drop(file);
            let mut rec = [0u8; 8];
            rec[..4].copy_from_slice(&(slot.file as u32).to_le_bytes());
            rec[4..].copy_from_slice(&(t.part as u32).to_le_bytes());
            self.journal.lock().unwrap().write_all(&rec).map_err(io)?;
            self.written.fetch_add(p.size as u64, SeqCst);
            if slot.left.fetch_sub(1, SeqCst) == 1 {
                self.finish(slot)?;
            }
        }
        Ok(())
    }

    fn finish(&self, slot: &Slot) -> Res<()> {
        let entry = &self.m.files[slot.file];
        let io = |e: std::io::Error| format!("{}: {}", entry.name, io_text(&e));
        self.handle(slot).map_err(io)?;
        slot.handle.lock().unwrap().take();
        let part = part_path(self.root, entry);
        if hash_file(&part, &mut |_| true).map_err(io)? == entry.sha {
            fs::rename(&part, final_path(self.root, entry)).map_err(io)?;
            self.files.fetch_add(1, SeqCst);
            Ok(())
        } else {
            self.errors.lock().unwrap().push(format!("{}: wrong SHA-1", entry.name));
            fs::remove_file(&part).map_err(io)
        }
    }

    fn worker(&self, id: usize) {
        while !self.stop.load(SeqCst) {
            let i = self.next.fetch_add(1, SeqCst);
            let Some((chunk, targets)) = self.plan.jobs.get(i) else { return };
            self.current.store(self.plan.slots[targets[0].slot].file, SeqCst);
            let why = match self.fetch(*chunk, id + i) {
                Ok(data) => {
                    if let Err(e) = self.write(targets, &data) {
                        return self.fail(e);
                    }
                    self.chunks.fetch_add(1, SeqCst);
                    continue;
                }
                Err(Fetch::Stopped) => return,
                Err(Fetch::Failed(why)) => why,
                Err(Fetch::Gone) => "no longer hosted by Epic".into(),
            };
            for t in targets {
                let name = &self.m.files[self.plan.slots[t.slot].file].name;
                self.errors.lock().unwrap().push(format!("{name}: {why}"));
            }
        }
    }
}

fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= GIB {
        format!("{:.2} GiB", n / GIB)
    } else {
        format!("{:.1} MiB", n / MIB)
    }
}

fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

struct Frame<'a> {
    action: &'a str,
    target: String,
    fraction: f64,
    rows: Vec<[String; 4]>,
    file: &'a str,
    state: Option<&'a str>,
    hint: &'a str,
}

fn draw(screen: &Screen, f: Frame) {
    let width = ui::size().0;
    let percent = format!("{:>5.1}%", f.fraction * 100.0);
    let mut lines = ui::logo();
    lines.push(format!("  {} {}  {}", bold("▌", ui::ACCENT), bold(f.action, ui::TEXT), paint(&f.target, ui::CYAN)));
    lines.push(String::new());
    let bar = ui::bar(f.fraction, width.saturating_sub(22).clamp(20, 64));
    lines.push(format!("  {bar}  {}", bold(&percent, ui::TEXT)));
    lines.push(String::new());
    for [a, b, c, d] in f.rows {
        let left = format!("{}{}", paint(&format!("{a:<13}"), ui::MUTED), paint(&format!("{b:<26}"), ui::TEXT));
        let right = format!("{}{}", paint(&format!("{c:<11}"), ui::MUTED), paint(&d, ui::TEXT));
        lines.push(format!("  {}  {left}{right}", paint("│", ui::LINE)));
    }
    lines.push(String::new());
    lines.push(match f.state {
        Some(state) => format!("  {}", paint(state, ui::YELLOW)),
        None => format!("  {}{}", paint("→ ", ui::MUTED), paint(&ui::tail(f.file, width.saturating_sub(8)), ui::DIM)),
    });
    lines.push(String::new());
    lines.push(ui::hint(f.hint));
    screen.draw(&lines);
}

fn progress(ctx: &Ctx, workers: usize, screen: Option<&Screen>, finished: &AtomicBool) {
    let network: u64 = ctx.plan.jobs.iter().map(|j| ctx.m.chunks[j.0].compressed).sum();
    let start = Instant::now();
    let mut samples: VecDeque<(Instant, u64)> = VecDeque::from([(start, 0)]);
    let mut tick = 0u32;
    loop {
        let end = finished.load(SeqCst);
        if screen.is_some_and(Screen::stop_requested) {
            ctx.fail(STOPPED.into());
        }
        let net = ctx.network.load(SeqCst);
        let written = ctx.written.load(SeqCst);
        let now = Instant::now();
        samples.push_back((now, net));
        while samples.len() > 2 && now - samples[0].0 > Duration::from_secs(8) {
            samples.pop_front();
        }
        let span = (now - samples[0].0).as_secs_f64();
        let speed = if span > 0.2 { (net - samples[0].1) as f64 / span } else { 0.0 };
        let left = if speed > 1.0 { clock((network.saturating_sub(net) as f64 / speed) as u64) } else { "--:--".into() };
        let fraction = if ctx.plan.todo == 0 { 1.0 } else { written as f64 / ctx.plan.todo as f64 };
        let rate = format!("{:.1} MiB/s", speed / MIB);
        let (files, chunks) = (ctx.files.load(SeqCst), ctx.chunks.load(SeqCst));
        if let Some(screen) = screen {
            let state = if ctx.stop.load(SeqCst) {
                Some("Stopping, finishing the current writes...")
            } else if ctx.offline.load(SeqCst) {
                Some("Connection lost, trying again...")
            } else {
                None
            };
            let row = |a: &str, b: String, c: &str, d: String| [a.to_string(), b, c.to_string(), d];
            draw(screen, Frame {
                action: "Downloading",
                target: format!("Fortnite 32.11  {}", ctx.root.display()),
                fraction,
                rows: vec![
                    row("Downloaded", format!("{} / {}", bytes(net), bytes(network)), "Network", rate),
                    row("Written", format!("{} / {}", bytes(written), bytes(ctx.plan.todo)), "Remaining", left),
                    row("Files", format!("{files} / {}", ctx.plan.slots.len()), "Elapsed", clock(start.elapsed().as_secs())),
                    row(
                        "Chunks",
                        format!("{chunks} / {}", ctx.plan.jobs.len()),
                        "Workers",
                        format!("{} of {workers} active", ctx.active.load(SeqCst)),
                    ),
                ],
                file: &ctx.m.files[ctx.current.load(SeqCst)].name,
                state,
                hint: "ctrl+c stops, progress is saved",
            });
        } else if end || tick % 20 == 0 {
            println!(
                "{:5.1}%  {} / {}  {rate}  files {files}/{}  left {left}",
                fraction * 100.0,
                bytes(written),
                bytes(ctx.plan.todo),
                ctx.plan.slots.len()
            );
        }
        if end {
            return;
        }
        tick += 1;
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn download(m: &Manifest, root: &Path, selected: &[usize], workers: usize, screen: Option<&Screen>) -> Res<()> {
    let state = root.join(STATE_DIR);
    fs::create_dir_all(&state).map_err(|e| format!("{}: {}", state.display(), io_text(&e)))?;
    let journal = state.join("journal.bin");
    let locked = |e: std::io::Error| format!("{}: {}", journal.display(), io_text(&e));
    let mut errors = Vec::new();
    for _ in 0..3 {
        let mut done = read_journal(&journal).map_err(locked)?;
        let plan = make_plan(m, root, selected, &mut done);
        if plan.slots.is_empty() {
            let _ = fs::remove_dir_all(&state);
            return Ok(());
        }
        if let Some((free, _)) = disk_space(root) {
            let need = plan.disk + (512 << 20);
            if free < need {
                return Err(format!("Not enough disk space: {} needed, {} free", bytes(need), bytes(free)));
            }
        }
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .share_mode(0)
            .open(&journal)
            .map_err(locked)?;
        let kept: Vec<u8> = done.iter().flat_map(|(f, p)| [f.to_le_bytes(), p.to_le_bytes()].concat()).collect();
        file.write_all(&kept).map_err(locked)?;

        let ctx = Ctx {
            m,
            root,
            plan: &plan,
            agent: ureq::AgentBuilder::new()
                .user_agent(concat!("lithium/", env!("CARGO_PKG_VERSION")))
                .max_idle_connections(workers * 4)
                .max_idle_connections_per_host(workers)
                .timeout_connect(Duration::from_secs(15))
                .timeout_read(Duration::from_secs(30))
                .build(),
            journal: Mutex::new(file),
            next: AtomicUsize::new(0),
            written: AtomicU64::new(0),
            network: AtomicU64::new(0),
            chunks: AtomicUsize::new(0),
            files: AtomicUsize::new(0),
            current: AtomicUsize::new(plan.slots[0].file),
            active: AtomicUsize::new(0),
            offline: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            fatal: Mutex::new(None),
            errors: Mutex::new(Vec::new()),
        };
        let finished = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| progress(&ctx, workers, screen, &finished));
            let ready: Vec<&Slot> = plan.slots.iter().filter(|s| s.left.load(SeqCst) == 0).collect();
            for slot in ready {
                if let Err(e) = ctx.finish(slot) {
                    ctx.fail(e);
                }
            }
            let ctx = &ctx;
            let run = move |id| {
                ctx.active.fetch_add(1, SeqCst);
                ctx.worker(id);
                ctx.active.fetch_sub(1, SeqCst);
            };
            let all: Vec<_> = (0..workers).map(|id| s.spawn(move || run(id))).collect();
            for w in all {
                if w.join().is_err() {
                    ctx.fail("internal error".into());
                }
            }
            finished.store(true, SeqCst);
        });
        let (fatal, pass_errors) = (ctx.fatal.into_inner().unwrap(), ctx.errors.into_inner().unwrap());
        drop(ctx.journal);
        if let Some(e) = fatal {
            return Err(e);
        }
        errors = pass_errors;
        if errors.is_empty() {
            let _ = fs::remove_dir_all(&state);
            return Ok(());
        }
    }
    errors.sort();
    errors.dedup();
    let hidden = errors.len().saturating_sub(10);
    errors.truncate(10);
    if hidden > 0 {
        errors.push(format!("and {hidden} more"));
    }
    Err(format!("Some files are incomplete:\n{}", errors.join("\n")))
}

pub fn verify(m: &Manifest, root: &Path, selected: &[usize], screen: Option<&Screen>) -> Option<Vec<String>> {
    let total: u64 = selected.iter().map(|&i| m.files[i].size).sum();
    let start = Instant::now();
    let mut painted: Option<Instant> = None;
    let mut read = 0u64;
    let mut bad = Vec::new();
    for (i, &fi) in selected.iter().enumerate() {
        let f = &m.files[fi];
        let mut stopped = false;
        let mut tick = |n: u64| {
            read += n;
            let Some(screen) = screen else { return true };
            if painted.is_some_and(|p| p.elapsed() < Duration::from_millis(100)) {
                return true;
            }
            painted = Some(Instant::now());
            stopped = screen.stop_requested();
            let seconds = start.elapsed().as_secs_f64().max(0.001);
            let row = |a: &str, b: String, c: &str, d: String| [a.to_string(), b, c.to_string(), d];
            draw(screen, Frame {
                action: "Verifying",
                target: format!("Fortnite 32.11  {}", root.display()),
                fraction: read as f64 / total.max(1) as f64,
                rows: vec![
                    row("Checked", format!("{} / {}", bytes(read), bytes(total)), "Disk", format!("{:.0} MiB/s", read as f64 / seconds / MIB)),
                    row("Files", format!("{i} / {}", selected.len()), "Elapsed", clock(seconds as u64)),
                    row("Bad files", bad.len().to_string(), "", String::new()),
                ],
                file: &f.name,
                state: None,
                hint: "ctrl+c stops",
            });
            !stopped
        };
        let path = final_path(root, f);
        let ok = tick(0) && size_of(&path) == Some(f.size) && hash_file(&path, &mut tick).is_ok_and(|h| h == f.sha);
        if stopped {
            return None;
        }
        if !ok {
            bad.push(f.name.clone());
        }
    }
    Some(bad)
}
