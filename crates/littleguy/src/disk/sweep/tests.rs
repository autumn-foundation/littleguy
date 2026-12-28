use std::fs::FileTimes;
use std::time::SystemTime;

use super::*;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const GIB: u64 = 1 << 30;

/// A fake cargo `target` folder at `dir`, with one profile and one file.
fn build(dir: &Path) {
    std::fs::create_dir_all(dir.join("debug/deps")).unwrap();
    std::fs::write(
        dir.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    std::fs::write(dir.join("debug/.cargo-lock"), "").unwrap();
    std::fs::write(dir.join("debug/deps/libapp.rlib"), vec![7_u8; 64 << 10]).unwrap();
}

/// Sets the read and the change time of each file under `dir` to `ms`.
fn age(dir: &Path, ms: i64) {
    let at = SystemTime::UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap());
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                File::options()
                    .write(true)
                    .open(entry.path())
                    .unwrap()
                    .set_times(FileTimes::new().set_accessed(at).set_modified(at))
                    .unwrap();
            }
        }
    }
}

fn settings(roots: Vec<PathBuf>, disk: &Path) -> Settings {
    Settings {
        config: DiskConfig::default(),
        roots,
        cargo_home: None,
        disk_path: disk.to_path_buf(),
    }
}

/// A disk with room: 50 of 100 GiB free.
const ROOMY: Space = Space {
    total: 100 * GIB,
    free: 50 * GIB,
};

/// A disk with 1 of 100 GiB free.
fn low_disk() -> Space {
    Space {
        total: 100 * GIB,
        free: GIB,
    }
}

/// A machine where no cargo runs.
const fn idle_machine() -> bool {
    false
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

#[test]
fn the_search_finds_each_build_and_skips_hidden_folders() {
    let root = tempfile::tempdir().unwrap();
    build(&root.path().join("app/target"));
    build(&root.path().join("tools/cli/target"));
    build(&root.path().join(".git/app/target"));
    std::fs::create_dir_all(root.path().join("app/src")).unwrap();
    // A plain folder named target is no build.
    std::fs::create_dir_all(root.path().join("web/target")).unwrap();
    let mut found = Vec::new();
    find_builds(root.path(), None, &mut found);
    found.sort();
    assert_eq!(
        found,
        [
            root.path().join("app/target"),
            root.path().join("tools/cli/target")
        ]
    );
}

#[test]
fn a_cache_tag_alone_is_no_build() {
    let root = tempfile::tempdir().unwrap();
    // Cargo tags its registry with a CACHEDIR.TAG too.
    let registry = root.path().join("cargo/registry");
    std::fs::create_dir_all(registry.join("index")).unwrap();
    std::fs::write(
        registry.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    let mut found = Vec::new();
    find_builds(root.path(), None, &mut found);
    assert_eq!(found, Vec::<PathBuf>::new());
}

#[test]
fn the_search_skips_the_cargo_home() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("cargo");
    build(&home.join("registry"));
    build(&root.path().join("app/target"));
    let mut found = Vec::new();
    find_builds(root.path(), Some(&home), &mut found);
    assert_eq!(found, [root.path().join("app/target")]);
    let mut found = Vec::new();
    find_builds(&home, Some(&home), &mut found);
    assert_eq!(found, Vec::<PathBuf>::new());
}

#[test]
fn a_root_that_is_a_build_counts_as_one() {
    let root = tempfile::tempdir().unwrap();
    build(root.path());
    let mut found = Vec::new();
    find_builds(root.path(), None, &mut found);
    assert_eq!(found, [root.path().to_path_buf()]);
}

#[test]
fn the_measure_counts_bytes_and_the_last_use() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    let then = now_ms() - 3 * DAY_MS;
    age(&target, then);
    let folders = measure(&settings(vec![root.path().into()], root.path()), now_ms());
    assert_eq!(folders.len(), 1);
    let folder = &folders[0];
    assert_eq!(folder.kind, FolderKind::Build);
    assert!(folder.bytes >= 64 << 10, "{}", folder.bytes);
    assert_eq!(folder.last_used_ms / 1000, then / 1000);
    assert!(!folder.busy);
}

#[test]
fn a_stale_build_goes_and_a_recent_one_stays() {
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old").join("target");
    let new = root.path().join("new").join("target");
    build(&old);
    build(&new);
    let now = now_ms();
    age(&old, now - 8 * DAY_MS);
    age(&new, now - DAY_MS);
    let settings = settings(vec![root.path().into()], root.path());
    let mut folders = measure(&settings, now);
    let report = sweep(&settings, ROOMY, &mut folders, None, now, idle_machine);
    assert_eq!(report.removed.len(), 1, "{report:?}");
    assert_eq!(report.removed[0].path, old.display().to_string());
    assert_eq!(report.removed[0].why, "stale");
    assert!(!old.exists());
    assert!(new.exists());
}

#[test]
fn a_build_that_cargo_holds_stays() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    age(&target, now_ms() - 30 * DAY_MS);
    let held = File::options()
        .read(true)
        .write(true)
        .open(target.join("debug/.cargo-lock"))
        .unwrap();
    held.lock().unwrap();
    let settings = settings(vec![root.path().into()], root.path());
    let mut folders = measure(&settings, now_ms());
    assert!(folders[0].busy);
    let report = sweep(
        &settings,
        ROOMY,
        &mut folders,
        Some(SweepScope::Idle),
        now_ms(),
        idle_machine,
    );
    assert_eq!(report.removed, Vec::<Removed>::new());
    assert_eq!(report.kept_busy, 1);
    assert!(target.exists());
}

#[test]
fn a_build_that_cargo_locks_after_the_measure_stays() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    age(&target, now_ms() - 30 * DAY_MS);
    let settings = settings(vec![root.path().into()], root.path());
    let mut folders = measure(&settings, now_ms());
    assert!(!folders[0].busy);
    let held = File::options()
        .read(true)
        .write(true)
        .open(target.join("debug/.cargo-lock"))
        .unwrap();
    held.lock().unwrap();
    let report = sweep(&settings, ROOMY, &mut folders, None, now_ms(), idle_machine);
    assert_eq!(report.removed, Vec::<Removed>::new());
    assert_eq!(report.kept_busy, 1);
    assert!(target.exists());
}

#[test]
fn a_low_disk_removes_the_oldest_builds_until_the_goal() {
    let root = tempfile::tempdir().unwrap();
    let now = now_ms();
    let mut folders = Vec::new();
    for (name, days) in [("a", 1), ("b", 3), ("c", 2)] {
        let target = root.path().join(name).join("target");
        build(&target);
        age(&target, now - days * DAY_MS);
        folders.push(Folder {
            path: target.display().to_string(),
            kind: FolderKind::Build,
            bytes: 6 * GIB,
            last_used_ms: now - days * DAY_MS,
            busy: false,
        });
    }
    let settings = settings(vec![root.path().into()], root.path());
    // 10 GiB free of 100 is under 15%. The goal of 25% lacks 15 GiB.
    let low = Space {
        total: 100 * GIB,
        free: 10 * GIB,
    };
    let report = sweep(&settings, low, &mut folders, None, now, idle_machine);
    let gone: Vec<&str> = report.removed.iter().map(|r| r.why.as_str()).collect();
    assert_eq!(gone, ["short", "short", "short"], "{report:?}");
    // b (6) then c (6) leave 3 GiB short, so a goes as well.
    assert_eq!(report.freed_bytes, 18 * GIB);
    let ten = Space {
        total: 100 * GIB,
        free: 14 * GIB,
    };
    let root = tempfile::tempdir().unwrap();
    let mut folders = Vec::new();
    for (name, days) in [("a", 1), ("b", 3), ("c", 2)] {
        let target = root.path().join(name).join("target");
        build(&target);
        folders.push(Folder {
            path: target.display().to_string(),
            kind: FolderKind::Build,
            bytes: 6 * GIB,
            last_used_ms: now - days * DAY_MS,
            busy: false,
        });
    }
    // 14 GiB free lacks 11 GiB: b then c go, and a stays.
    let report = sweep(&settings, ten, &mut folders, None, now, idle_machine);
    let paths: Vec<String> = report.removed.iter().map(|r| r.path.clone()).collect();
    assert_eq!(
        paths,
        [
            root.path().join("b").join("target").display().to_string(),
            root.path().join("c").join("target").display().to_string()
        ]
    );
    assert!(root.path().join("a/target").exists());
}

#[test]
fn a_fresh_build_stays_even_on_a_low_disk() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    let settings = settings(vec![root.path().into()], root.path());
    let mut folders = measure(&settings, now_ms());
    let low = Space {
        total: 100 * GIB,
        free: GIB,
    };
    let report = sweep(
        &settings,
        low,
        &mut folders,
        Some(SweepScope::Idle),
        now_ms(),
        idle_machine,
    );
    assert_eq!(report.removed, Vec::<Removed>::new());
    assert_eq!(report.kept_busy, 1);
    assert!(target.exists());
}

/// A process that forks while the sweep holds a lock gets a copy of the
/// open file, and keeps it until its exec. The lock belongs to all copies.
#[test]
fn a_lock_ends_with_the_look_and_not_with_the_last_copy_of_its_file() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("target");
    build(&target);
    let locks = take_locks(&target).unwrap();
    let copies: Vec<File> = locks
        .iter()
        .map(|lock| lock.0.try_clone().unwrap())
        .collect();
    assert_eq!(copies.len(), 1);
    assert!(take_locks(&target).is_none(), "the lock holds");
    drop(locks);
    assert!(take_locks(&target).is_some(), "a copy keeps no lock");
    drop(copies);
}

#[test]
fn the_owner_can_remove_every_idle_build() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    let now = now_ms();
    age(&target, now - 60 * 60 * 1000);
    let settings = settings(vec![root.path().into()], root.path());
    let mut folders = measure(&settings, now);
    let kept = sweep(
        &settings,
        ROOMY,
        &mut folders.clone(),
        Some(SweepScope::Stale),
        now,
        idle_machine,
    );
    assert_eq!(
        kept.removed,
        Vec::<Removed>::new(),
        "the stale scope keeps a build of an hour"
    );
    let report = sweep(
        &settings,
        ROOMY,
        &mut folders,
        Some(SweepScope::Idle),
        now,
        idle_machine,
    );
    assert_eq!(report.removed.len(), 1);
    assert_eq!(report.removed[0].why, "asked");
    assert_eq!(report.asked, Some(SweepScope::Idle));
    assert!(!target.exists());
}

#[test]
fn a_cargo_cache_goes_only_for_room() {
    let home = tempfile::tempdir().unwrap();
    let src = home
        .path()
        .join("registry/src/index.crates.io-1949cf8c6b5b557f/serde-1.0.0");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("lib.rs"), "pub fn f() {}").unwrap();
    let now = now_ms();
    age(home.path(), now - 90 * DAY_MS);
    let mut settings = settings(Vec::new(), home.path());
    settings.cargo_home = Some(home.path().to_path_buf());
    let mut folders = measure(&settings, now);
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].kind, FolderKind::Cache);
    let roomy = sweep(
        &settings,
        ROOMY,
        &mut folders.clone(),
        Some(SweepScope::Idle),
        now,
        idle_machine,
    );
    assert_eq!(roomy.removed, Vec::<Removed>::new(), "{roomy:?}");
    let busy = sweep(
        &settings,
        low_disk(),
        &mut folders.clone(),
        None,
        now,
        || true,
    );
    assert_eq!(
        busy.removed,
        Vec::<Removed>::new(),
        "a running cargo keeps each cache"
    );
    assert_eq!(busy.kept_busy, 1);
    let report = sweep(&settings, low_disk(), &mut folders, None, now, idle_machine);
    assert_eq!(report.removed.len(), 1, "{report:?}");
    assert_eq!(report.removed[0].why, "short");
    assert!(!home.path().join("registry/src").exists());
}

#[test]
fn a_missing_folder_is_an_error_in_the_report() {
    let root = tempfile::tempdir().unwrap();
    let settings = settings(Vec::new(), root.path());
    let mut folders = vec![Folder {
        path: root.path().join("gone/target").display().to_string(),
        kind: FolderKind::Build,
        bytes: GIB,
        last_used_ms: 0,
        busy: false,
    }];
    let report = sweep(&settings, ROOMY, &mut folders, None, now_ms(), idle_machine);
    assert_eq!(report.removed, Vec::<Removed>::new());
    assert_eq!(report.errors.len(), 1, "{report:?}");
}

#[test]
fn the_space_of_a_real_folder_reads() {
    let root = tempfile::tempdir().unwrap();
    let space = space(root.path()).unwrap();
    assert!(space.total > 0);
    assert!(space.free <= space.total);
}

#[test]
fn a_wider_ask_wins() {
    let root = tempfile::tempdir().unwrap();
    let disk = Disk::new(settings(Vec::new(), root.path()));
    disk.ask(SweepScope::Idle);
    disk.ask(SweepScope::Stale);
    assert_eq!(disk.state().asked, Some(SweepScope::Idle));
    let health = disk.health().unwrap();
    assert!(
        health.running,
        "an ask shows as running until its pass ends"
    );
    assert!(health.sampled_ms.is_none());
}

#[test]
fn a_pass_with_the_sweep_off_only_measures() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    age(&target, now_ms() - 30 * DAY_MS);
    let mut settings = settings(vec![root.path().into()], root.path());
    settings.config.sweep = false;
    let disk = Disk::new(settings);
    disk.pass(None);
    let health = disk.health().unwrap();
    assert_eq!(health.folders.len(), 1);
    assert!(health.last_sweep.is_none());
    assert!(target.exists());
    disk.pass(Some(SweepScope::Stale));
    let health = disk.health().unwrap();
    assert_eq!(
        health.folders,
        Vec::<Folder>::new(),
        "a removed folder leaves the report"
    );
    let last = health.last_sweep.unwrap();
    assert_eq!(last.removed.len(), 1);
    assert_eq!(last.asked, Some(SweepScope::Stale));
    assert!(!target.exists());
}

#[tokio::test]
async fn an_asked_no_op_sweep_publishes_its_report_and_stops_running() {
    // An empty root keeps the sweep a no-op even on a nearly full disk.
    let root = tempfile::tempdir().unwrap();
    let disk = Disk::new(settings(vec![root.path().into()], root.path()));
    disk.ask(SweepScope::Stale);
    assert!(disk.health().unwrap().running);
    let worker = tokio::spawn(Arc::clone(&disk).run_forever());
    tokio::time::timeout(Duration::from_secs(5), async {
        while disk.health().unwrap().running {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the requested sweep must finish");
    worker.abort();
    let last = disk.health().unwrap().last_sweep.unwrap();
    assert_eq!(last.asked, Some(SweepScope::Stale));
    assert_eq!(last.removed, Vec::<Removed>::new());
    assert_eq!(last.errors, Vec::<String>::new());
    assert_eq!(last.freed_bytes, 0);
    assert_eq!(last.kept_busy, 0);
}

#[cfg(unix)]
#[test]
fn the_process_scan_reads_this_machine() {
    // The test starts its own builder: `sleep` through a link named
    // `cargo`. The kernel names a process after the path that it runs, and
    // a link needs no write, so no other test can hold the file open.
    // A test binary may run with no cargo above it, such as under a rerun
    // harness, so the scan must not lean on the runner. A machine with no
    // `/proc` counts as building, so the assert holds there too.
    let dir = tempfile::tempdir().unwrap();
    let cargo = dir.path().join("cargo");
    std::os::unix::fs::symlink("/bin/sleep", &cargo).unwrap();
    let mut builder = std::process::Command::new(&cargo)
        .arg("30")
        .spawn()
        .unwrap();
    let pid = builder.id();
    // The spawn returns when the exec replaces the memory of the child. The
    // kernel gives the child its new name a moment later. So the test
    // waits for the name, and a busy machine does not fail the scan.
    let comm = format!("/proc/{pid}/comm");
    for _ in 0..500 {
        match std::fs::read_to_string(&comm) {
            Ok(name) if name.trim() != "cargo" => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            _ => break,
        }
    }
    let seen = builders_run();
    // A miss says what the table held for the builder, so a rare miss
    // names its cause.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
    let again = builders_run();
    builder.kill().unwrap();
    builder.wait().unwrap();
    assert!(
        seen,
        "the scan missed the running `cargo` {pid}: stat {stat:?}, a second scan saw it: {again}"
    );
}

// On Windows each link counts (see `files::Linked`).
#[cfg(unix)]
#[test]
fn a_hard_linked_artifact_counts_once() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    let (before, _) = size_and_use(&target);
    std::fs::hard_link(
        target.join("debug/deps/libapp.rlib"),
        target.join("debug/libapp.rlib"),
    )
    .unwrap();
    let (after, _) = size_and_use(&target);
    assert_eq!(after, before, "the link adds no bytes");
}

#[test]
fn a_folder_on_another_disk_goes_only_as_stale() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("app/target");
    build(&target);
    let now = now_ms();
    age(&target, now - DAY_MS);
    // A disk path that cannot be read matches no folder.
    let settings = settings(vec![root.path().into()], &root.path().join("gone"));
    let mut folders = measure(&settings, now);
    let report = sweep(&settings, low_disk(), &mut folders, None, now, idle_machine);
    assert_eq!(report.removed, Vec::<Removed>::new());
    assert!(target.exists());
}

#[cfg(unix)]
#[test]
fn temp_on_the_same_device_or_missing_is_omitted() {
    let root = tempfile::tempdir().unwrap();
    let alias = root.path().join("alias");
    assert!(temp_disk(root.path(), &alias).is_none());
    std::os::unix::fs::symlink(root.path(), &alias).unwrap();
    assert!(temp_disk(root.path(), &alias).is_none());
    let (bytes, inodes) = files::capacity(root.path()).unwrap();
    let stat = rustix::fs::statvfs(root.path()).unwrap();
    assert_eq!(bytes.total, stat.f_blocks.saturating_mul(stat.f_frsize));
    assert_eq!(inodes.is_some(), stat.f_files > 0);
}
