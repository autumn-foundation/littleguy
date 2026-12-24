//! The build sweep of `lg serve` (ADR `old-builds-leave-the-disk`).
//!
//! [`Disk::run_forever`] measures the folders once an hour, and when the
//! owner asks. Each pass runs on the blocking pool under
//! `sprite_task::while_busy`, so a pause never cuts a removal in half.
//!
//! A build holds its `target` folder with a lock file: cargo locks
//! `.cargo-lock` in each profile folder while it builds. The sweep takes
//! each of those locks without waiting. A lock that it cannot take marks
//! the folder busy, and the folder stays. The sweep keeps the locks while
//! it removes the folder, so no build starts inside it meanwhile.
//!
//! A cargo cache has no lock that covers a compile, because rustc reads
//! the sources of `registry/src` with no lock. So a cache counts as busy
//! while any cargo or rustc process runs. A folder that changed in the
//! last [`FRESH`] counts as busy too: a job between two cargo calls holds
//! no lock.

use std::collections::BTreeSet;
use std::fs::{File, TryLockError};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use littleguy_core::DiskConfig;
use littleguy_core::build_sweep::{Pick, pick, short_of};
use tokio::sync::Notify;

use super::{DiskHealth, Folder, FolderKind, Removed, SweepReport, SweepRules, SweepScope};

/// The time between two hourly passes.
pub const SWEEP_EVERY: Duration = Duration::from_hours(1);

/// How often the loop checks whether a pass is due. A paused Sprite runs
/// no task, so the first check after a resume takes the pass that is due.
const CHECK_EVERY: Duration = Duration::from_mins(5);

/// A folder that changed this recently counts as busy.
pub const FRESH: Duration = Duration::from_mins(10);

/// How deep under a root the sweep looks for a `target` folder.
const MAX_DEPTH: usize = 4;

/// The most folders that one pass measures.
const MAX_FOLDERS: usize = 200;

/// The most errors that one report keeps.
const MAX_ERRORS: usize = 10;

/// The processes whose run makes each cargo cache busy.
const BUILDERS: [&str; 4] = ["cargo", "rustc", "rustdoc", "clippy-driver"];

/// The caches of a cargo home that cargo makes again with no network:
/// `registry/src` from `registry/cache`, and `git/checkouts` from `git/db`.
const CACHES: [&str; 2] = ["registry/src", "git/checkouts"];

/// Where the sweep looks, as the daemon resolves it from the config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The `[disk]` section, or its defaults.
    pub config: DiskConfig,
    /// The folders to search for builds: the project checkouts and
    /// `[disk] roots`, each absolute.
    pub roots: Vec<PathBuf>,
    /// The cargo home, when one is known.
    pub cargo_home: Option<PathBuf>,
    /// The folder whose file system the report describes.
    pub disk_path: PathBuf,
}

impl Settings {
    const fn rules(&self) -> SweepRules {
        SweepRules {
            sweep: self.config.sweep,
            stale_days: self.config.stale_days,
            low_free_percent: self.config.low_free_percent,
            goal_free_percent: self.config.goal_free_percent,
        }
    }
}

/// The space of a file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// The bytes of the file system.
    pub total: u64,
    /// The bytes free to an unprivileged user.
    pub free: u64,
}

/// The space of the file system that holds `path`.
///
/// # Errors
///
/// Returns the error of `statvfs`.
pub fn space(path: &Path) -> std::io::Result<Space> {
    capacity(path).map(|(space, _)| space)
}

fn capacity(path: &Path) -> std::io::Result<(Space, Option<u64>)> {
    let stat = rustix::fs::statvfs(path)?;
    let space = Space {
        total: stat.f_blocks.saturating_mul(stat.f_frsize),
        free: stat.f_bavail.saturating_mul(stat.f_frsize),
    };
    Ok((space, (stat.f_files > 0).then_some(stat.f_favail)))
}

// A missing temp directory must not hide a healthy primary reading.
fn temp_disk(primary: &Path, temp: &Path) -> Option<super::TempDisk> {
    if primary.metadata().ok()?.dev() == temp.metadata().ok()?.dev() {
        return None;
    }
    let (space, free_inodes) = capacity(temp).ok()?;
    Some(super::TempDisk {
        path: temp.display().to_string(),
        total_bytes: space.total,
        free_bytes: space.free,
        free_inodes,
    })
}

/// What the loop knows between passes.
#[derive(Debug, Default)]
struct State {
    sampled_ms: Option<i64>,
    folders: Vec<Folder>,
    last: Option<SweepReport>,
    running: bool,
    asked: Option<SweepScope>,
    last_pass_ms: Option<i64>,
}

/// The disk report and the build sweep of one daemon.
#[derive(Debug)]
pub struct Disk {
    settings: RwLock<Settings>,
    state: Mutex<State>,
    wake: Notify,
}

impl Disk {
    /// A sweep with `settings`. Nothing runs until [`Self::run_forever`].
    #[must_use]
    pub fn new(settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            settings: RwLock::new(settings),
            state: Mutex::new(State::default()),
            wake: Notify::new(),
        })
    }

    /// Takes new settings, after a reload or a move of the checkouts.
    pub fn configure(&self, settings: Settings) {
        let mut now = self
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if *now != settings {
            *now = settings;
        }
    }

    fn settings(&self) -> Settings {
        self.settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The report: the space now, and the folders of the last measure.
    ///
    /// # Errors
    ///
    /// Returns why the space cannot be read.
    pub fn health(&self) -> std::io::Result<DiskHealth> {
        let settings = self.settings();
        let (space, free_inodes) = capacity(&settings.disk_path)?;
        let temp = temp_disk(&settings.disk_path, &std::env::temp_dir());
        let observed_ms = Some(jiff::Timestamp::now().as_millisecond());
        let state = self.state();
        Ok(DiskHealth {
            path: settings.disk_path.display().to_string(),
            total_bytes: space.total,
            free_bytes: space.free,
            observed_ms,
            free_inodes,
            temp,
            sampled_ms: state.sampled_ms,
            folders: state.folders.clone(),
            rules: settings.rules(),
            last_sweep: state.last.clone(),
            running: state.running || state.asked.is_some(),
        })
    }

    /// Asks for a sweep of `scope` now. A wider scope wins over a narrower
    /// one that waits.
    pub fn ask(&self, scope: SweepScope) {
        {
            let mut state = self.state();
            state.asked = Some(match (state.asked, scope) {
                (Some(SweepScope::Idle), _) | (_, SweepScope::Idle) => SweepScope::Idle,
                _ => SweepScope::Stale,
            });
        }
        self.wake.notify_one();
    }

    /// Runs a pass at the start, then each [`SWEEP_EVERY`] and at each ask,
    /// for as long as the daemon runs. A failed pass only logs.
    pub async fn run_forever(self: Arc<Self>) {
        let mut ticker = tokio::time::interval(CHECK_EVERY);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                () = self.wake.notified() => {}
            }
            let now_ms = jiff::Timestamp::now().as_millisecond();
            let asked = {
                let mut state = self.state();
                let due = state
                    .last_pass_ms
                    .is_none_or(|last| now_ms.saturating_sub(last) >= millis(SWEEP_EVERY));
                let asked = state.asked.take();
                if !due && asked.is_none() {
                    continue;
                }
                state.running = true;
                asked
            };
            let me = Arc::clone(&self);
            let pass = tokio::task::spawn_blocking(move || me.pass(asked));
            if let Err(error) = crate::sprite_task::while_busy(pass).await {
                tracing::warn!(error = %error, "a build sweep pass failed");
            }
            let mut state = self.state();
            state.running = false;
            state.last_pass_ms = Some(now_ms);
        }
    }

    /// One pass: measure, then sweep when the rules or the owner say so.
    fn pass(&self, asked: Option<SweepScope>) {
        let settings = self.settings();
        let started_ms = jiff::Timestamp::now().as_millisecond();
        let mut folders = measure(&settings, started_ms);
        {
            let mut state = self.state();
            state.sampled_ms = Some(started_ms);
            state.folders.clone_from(&folders);
        }
        if !settings.config.sweep && asked.is_none() {
            return;
        }
        let space = match space(&settings.disk_path) {
            Ok(space) => space,
            Err(error) => {
                tracing::warn!(error = %error, "the build sweep cannot read the free space");
                return;
            }
        };
        let mut report = sweep(
            &settings,
            space,
            &mut folders,
            asked,
            started_ms,
            builders_run,
        );
        report.ended_ms = jiff::Timestamp::now().as_millisecond();
        if !report.removed.is_empty() || !report.errors.is_empty() {
            tracing::info!(
                freed = report.freed_bytes,
                removed = report.removed.len(),
                errors = report.errors.len(),
                "the build sweep made room"
            );
        }
        let mut state = self.state();
        let gone: BTreeSet<&str> = report.removed.iter().map(|r| r.path.as_str()).collect();
        folders.retain(|folder| !gone.contains(folder.path.as_str()));
        state.folders = folders;
        state.last = Some(report);
    }
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// Removes the folders that [`pick`] picks, oldest build first, then the
/// caches. Each removal holds the locks of its folder. `builders` says
/// whether a cargo or a rustc process runs now.
pub fn sweep(
    settings: &Settings,
    space: Space,
    folders: &mut [Folder],
    asked: Option<SweepScope>,
    now_ms: i64,
    builders: fn() -> bool,
) -> SweepReport {
    let config = &settings.config;
    let mut short = short_of(
        space.total,
        space.free,
        u64::from(config.low_free_percent),
        u64::from(config.goal_free_percent),
    );
    let stale_ms = u64::from(config.stale_days).saturating_mul(24 * 60 * 60 * 1000);
    let idle = asked == Some(SweepScope::Idle);
    folders.sort_by_key(|folder| (folder.kind == FolderKind::Cache, folder.last_used_ms));
    let building = builders();
    // Only a folder on the measured file system frees its space.
    let disk_dev = std::fs::metadata(&settings.disk_path)
        .ok()
        .map(|meta| meta.dev());
    let mut report = SweepReport {
        started_ms: now_ms,
        asked,
        ..SweepReport::default()
    };
    for folder in folders.iter() {
        let path = Path::new(&folder.path);
        let idle_ms = u64::try_from(now_ms.saturating_sub(folder.last_used_ms)).unwrap_or(0);
        let fresh = idle_ms < u64::try_from(FRESH.as_millis()).unwrap_or(u64::MAX);
        // Cargo ages its own caches out, so a cache goes only for room.
        let (stale, asked_all, busy) = match folder.kind {
            FolderKind::Build => (stale_ms, idle, folder.busy || fresh),
            FolderKind::Cache => (u64::MAX, false, folder.busy || fresh || building),
        };
        let on_disk =
            disk_dev.is_some() && std::fs::metadata(path).ok().map(|meta| meta.dev()) == disk_dev;
        let room = if on_disk { short } else { 0 };
        let why = pick(busy, idle_ms, stale, room, asked_all);
        if why == Pick::Keep {
            // A busy folder that would go otherwise counts as kept.
            if busy && pick(false, idle_ms, stale, room, asked_all) != Pick::Keep {
                report.kept_busy += 1;
            }
            continue;
        }
        let outcome = match folder.kind {
            FolderKind::Build => remove_build(path),
            FolderKind::Cache => remove_cache(path, settings.cargo_home.as_deref(), builders),
        };
        match outcome {
            Ok(true) => {
                if on_disk {
                    short = short.saturating_sub(folder.bytes);
                }
                report.freed_bytes = report.freed_bytes.saturating_add(folder.bytes);
                report.removed.push(Removed {
                    path: folder.path.clone(),
                    kind: folder.kind,
                    bytes: folder.bytes,
                    why: String::from(why.as_str()),
                });
            }
            Ok(false) => report.kept_busy += 1,
            Err(error) => {
                if report.errors.len() < MAX_ERRORS {
                    report.errors.push(format!("{}: {error}", folder.path));
                }
            }
        }
    }
    report
}

/// Removes the build at `path` under its locks. `Ok(false)` when a build
/// took a lock since the measure.
fn remove_build(path: &Path) -> std::io::Result<bool> {
    let Some(locks) = take_locks(path) else {
        return Ok(false);
    };
    let removed = std::fs::remove_dir_all(path);
    drop(locks);
    removed.map(|()| true)
}

/// Removes the cache at `path` under the package lock of cargo. `Ok(false)`
/// when cargo holds the lock or a build started since the measure.
fn remove_cache(
    path: &Path,
    cargo_home: Option<&Path>,
    builders: fn() -> bool,
) -> std::io::Result<bool> {
    let lock = match cargo_home {
        Some(home) => match try_lock(&home.join(".package-cache")) {
            Lock::Held => return Ok(false),
            Lock::Taken(file) => Some(file),
            Lock::None => None,
        },
        None => None,
    };
    if builders() {
        return Ok(false);
    }
    let removed = std::fs::remove_dir_all(path);
    drop(lock);
    removed.map(|()| true)
}

/// The outcome of one try of a lock.
enum Lock {
    /// Another process holds the lock.
    Held,
    /// The sweep holds the lock until the file drops.
    Taken(File),
    /// There is no lock file to take.
    None,
}

fn try_lock(path: &Path) -> Lock {
    let Ok(file) = File::options().read(true).write(true).open(path) else {
        return Lock::None;
    };
    match file.try_lock() {
        Ok(()) => Lock::Taken(file),
        Err(TryLockError::WouldBlock) => Lock::Held,
        Err(TryLockError::Error(_)) => Lock::None,
    }
}

/// Whether `name` names a lock file of cargo, such as `.cargo-lock`.
fn is_cargo_lock(name: &str) -> bool {
    name.starts_with(".cargo-") && name.ends_with("lock")
}

/// The cargo locks under the build at `path`, each taken, or `None` when a
/// build holds one. Cargo keeps one lock in each profile folder, at most
/// three levels down: `target/<triple>/debug/.cargo-lock`.
fn take_locks(path: &Path) -> Option<Vec<File>> {
    let mut taken = Vec::new();
    let mut stack = vec![(path.to_path_buf(), 0_usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if kind.is_file() && is_cargo_lock(&name) {
                match try_lock(&entry.path()) {
                    Lock::Held => return None,
                    Lock::Taken(file) => taken.push(file),
                    Lock::None => {}
                }
            } else if kind.is_dir()
                && depth < 2
                && !matches!(&*name, "deps" | "build" | "incremental" | ".fingerprint")
            {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    Some(taken)
}

/// Whether a cargo or a rustc process runs on this machine. A machine
/// with no `/proc`, such as macOS, cannot tell, so it counts as building
/// and keeps each cache.
fn builders_run() -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
            && std::fs::read_to_string(entry.path().join("comm"))
                .is_ok_and(|comm| BUILDERS.contains(&comm.trim()))
    })
}

/// Whether `dir` is a cargo `target` folder. Cargo writes a
/// `.rustc_info.json` at its top, and a `.cargo-lock` in each profile. A
/// `CACHEDIR.TAG` alone is no proof: cargo also tags its registry, and
/// other tools tag their caches.
fn is_build(dir: &Path) -> bool {
    if dir.join(".rustc_info.json").is_file() {
        return true;
    }
    dir.join("CACHEDIR.TAG").is_file()
        && std::fs::read_dir(dir).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.path().join(".cargo-lock").is_file())
        })
}

/// Each build folder under `root`, at most [`MAX_DEPTH`] down. The search
/// skips hidden folders, such as `.git`, and the cargo home `skip`. It
/// follows no link.
pub fn find_builds(root: &Path, skip: Option<&Path>, found: &mut Vec<PathBuf>) {
    // Only the cache rules may touch the cargo home, never the build rules.
    let skipped = |dir: &Path| skip.is_some_and(|home| dir.starts_with(home));
    if skipped(root) {
        return;
    }
    if is_build(root) {
        found.push(root.to_path_buf());
        return;
    }
    let mut stack = vec![(root.to_path_buf(), 0_usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && name != "node_modules"
            })
            .filter(|entry| !skipped(&entry.path()))
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for child in children {
            if found.len() >= MAX_FOLDERS {
                return;
            }
            if is_build(&child) {
                found.push(child);
            } else if depth + 1 < MAX_DEPTH {
                stack.push((child, depth + 1));
            }
        }
    }
}

/// The bytes on the disk and the last use of the files under `path`. The
/// last use is the later of the change and the read of each file, so a
/// build that cargo only reads stays fresh. A symbolic link counts as
/// itself, and a hard-linked file counts once.
pub fn size_and_use(path: &Path) -> (u64, i64) {
    let mut bytes = 0_u64;
    let mut last_ms = i64::MIN;
    // Cargo hard-links each artifact into its profile folder, so a file
    // with more than one link counts once.
    let mut linked = std::collections::HashSet::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.nlink() <= 1 || linked.insert((meta.dev(), meta.ino())) {
                bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                let used_s = meta.mtime().max(meta.atime());
                last_ms = last_ms.max(used_s.saturating_mul(1000));
            }
        }
    }
    if last_ms == i64::MIN {
        last_ms = std::fs::metadata(path).map_or(0, |meta| meta.mtime().saturating_mul(1000));
    }
    (bytes, last_ms)
}

/// Measures each build under the roots and each cache of the cargo home,
/// largest first.
pub fn measure(settings: &Settings, now_ms: i64) -> Vec<Folder> {
    let mut builds = Vec::new();
    for root in &settings.roots {
        find_builds(root, settings.cargo_home.as_deref(), &mut builds);
    }
    builds.sort();
    builds.dedup();
    let mut folders: Vec<Folder> = builds
        .into_iter()
        .map(|path| {
            let (bytes, last_used_ms) = size_and_use(&path);
            let busy = take_locks(&path).is_none();
            Folder {
                path: path.display().to_string(),
                kind: FolderKind::Build,
                bytes,
                last_used_ms,
                busy,
            }
        })
        .collect();
    if let Some(home) = &settings.cargo_home {
        let busy = matches!(try_lock(&home.join(".package-cache")), Lock::Held);
        for cache in CACHES {
            let path = home.join(cache);
            if !path.is_dir() {
                continue;
            }
            let (bytes, last_used_ms) = size_and_use(&path);
            folders.push(Folder {
                path: path.display().to_string(),
                kind: FolderKind::Cache,
                bytes,
                last_used_ms: last_used_ms.min(now_ms),
                busy,
            });
        }
    }
    folders.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    folders
}

#[cfg(test)]
mod tests;
