//! `lg serve` keeps its owner in a durable tenant (ADR `durability`).
//!
//! The test runs `lg serve` as a child process with `[durability]`.
//! `lg chat` talks to its daemon. A SIGTERM then stops the host, which
//! ships the tenant and the runtime to the replica.

// The tests stop a host with signals and read file modes.
#![cfg(unix)]
#![cfg(feature = "durability")]

use std::error::Error;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const LG: &str = env!("CARGO_BIN_EXE_lg");

/// A running `lg serve`, killed when the test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Host {
    dir: tempfile::TempDir,
    config: PathBuf,
    db: PathBuf,
    socket: PathBuf,
}

impl Host {
    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }
}

fn host() -> TestResult<Host> {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("lg.toml");
    // Port 0 picks a free port, so no two tests race for one.
    std::fs::write(
        &config,
        format!(
            "owner = \"mark\"\n[ui]\nbind = \"127.0.0.1:0\"\n[memory]\nbackend = \"sqlite\"\n\
             [durability]\n[durability.replica]\npath = \"{}\"\n",
            dir.path().join("replica").display()
        ),
    )?;
    Ok(Host {
        db: dir.path().join("lg.db"),
        socket: dir.path().join("lg.sock"),
        config,
        dir,
    })
}

/// The command of `lg serve` on `host`.
fn serve_command(host: &Host) -> Command {
    let mut command = Command::new(LG);
    command
        .arg("--socket")
        .arg(&host.socket)
        .arg("serve")
        .arg("--config")
        .arg(&host.config)
        .arg("--db")
        .arg(&host.db)
        .env("LG_LOG", "warn");
    command
}

/// Starts `lg serve` and waits until its socket answers.
fn serve(host: &Host) -> TestResult<Running> {
    serve_with(host, &host.config, &[])
}

/// [`serve`] with the config file `config` and the variables `vars`.
fn serve_with(host: &Host, config: &Path, vars: &[(&str, &str)]) -> TestResult<Running> {
    let child = Command::new(LG)
        .arg("--socket")
        .arg(&host.socket)
        .arg("serve")
        .arg("--config")
        .arg(config)
        .arg("--db")
        .arg(&host.db)
        .env("LG_LOG", "warn")
        .envs(vars.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    let running = Running(child);
    let deadline = Instant::now() + Duration::from_secs(60);
    while std::os::unix::net::UnixStream::connect(&host.socket).is_err() {
        if Instant::now() > deadline {
            return Err(format!("{} did not answer", host.socket.display()).into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(running)
}

/// `lg chat` on the host socket.
fn chat(host: &Host, id: &str, text: &str) -> TestResult<Output> {
    let mut command = Command::new(LG);
    command.arg("--socket").arg(&host.socket);
    Ok(command
        .args(["chat", "--message-id", id, text])
        .env("LG_LOG", "warn")
        .output()?)
}

fn answer(output: &Output) -> TestResult<String> {
    if !output.status.success() {
        return Err(format!("lg chat failed: {output:?}").into());
    }
    Ok(String::from_utf8(output.stdout.clone())?.trim().to_owned())
}

/// Sends SIGTERM and waits for the exit.
fn stop(running: Running) -> TestResult {
    let pid = i32::try_from(running.0.id())?;
    let status = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    assert!(status.success());
    let mut running = running;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(exit) = running.0.try_wait()? {
            assert!(exit.success(), "lg serve ended with {exit}");
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err("lg serve did not stop".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn exists(path: &Path) -> bool {
    path.exists()
}

#[test]
fn one_host_keeps_its_owner_in_a_durable_tenant() -> TestResult {
    let host = host()?;
    let running = serve(&host)?;
    let tea = chat(&host, "m-1", "tea")?;
    assert_eq!(answer(&tea)?, "littleguy (offline): you said 'tea'");
    let again = chat(&host, "m-1", "tea")?;
    assert_eq!(
        answer(&again)?,
        "(already delivered) littleguy (offline): you said 'tea'"
    );
    // A second host on the same home stops at its start.
    let second = serve_command(&host)
        .arg("--model")
        .arg("offline")
        .env("LG_SOCKET", host.path("other.sock"))
        .output()?;
    assert!(!second.status.success());
    let stderr = String::from_utf8(second.stderr)?;
    assert!(
        stderr.contains("lock") || stderr.contains("answers on"),
        "{stderr}"
    );
    stop(running)?;

    // The owner has its tenant database and its runtime in the root.
    assert!(exists(&host.path("fleet/mark.db")), "mark.db");
    assert!(
        exists(&host.path("fleet/mark.harvest.db")),
        "mark.harvest.db"
    );
    // The runtime lives in the root, not in `lg.db`.
    assert!(!exists(&host.db), "lg.db is still the runtime");
    // Both files shipped under the key of the owner.
    for key in [
        "replica/littleguy/tenants/mark",
        "replica/littleguy/tenants/mark/harvest",
    ] {
        assert!(exists(&host.path(key)), "{key}");
    }
    // The socket goes with the daemon.
    assert!(!exists(&host.socket));
    Ok(())
}

#[test]
fn an_f1_host_moves_its_runtime_into_the_root_and_keeps_its_runs() -> TestResult {
    let host = host()?;
    let first = serve(&host)?;
    assert_eq!(
        answer(&chat(&host, "m-1", "tea")?)?,
        "littleguy (offline): you said 'tea'"
    );
    stop(first)?;
    // A runtime that stays in `lg.db` stands for the F1 layout.
    let harvest = host.path("fleet/mark.harvest.db");
    std::fs::rename(&harvest, &host.db)?;

    // The next start moves it into the root again.
    let running = serve(&host)?;
    // The run of the first life came along: the id is a duplicate.
    assert_eq!(
        answer(&chat(&host, "m-1", "tea")?)?,
        "(already delivered) littleguy (offline): you said 'tea'"
    );
    stop(running)?;
    assert!(exists(&harvest));
    assert!(!exists(&host.db));
    Ok(())
}

/// The OAuth connections of the owner move into its tenant at the first
/// start with durability.
#[cfg(feature = "oauth")]
#[test]
fn the_oauth_store_moves_into_the_tenant_at_the_first_start() -> TestResult {
    // 32 zero bytes in base64. Tests only.
    let key = [(
        "LG_SAN_MATEO_KEY",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    )];
    let host = host()?;
    let oauth = "[san_mateo]\nbind = \"127.0.0.1:0\"\n[[san_mateo.integration]]\n\
                 key = \"google\"\nprovider = \"google\"\nclient_id = \"client-1\"\n";
    let durable = std::fs::read_to_string(&host.config)?;
    let (start, rest) = durable
        .split_once("[durability]")
        .ok_or("no [durability] in the config")?;
    // Before durability: San Mateo keeps its rows in san-mateo.db.
    let alone = host.path("alone.toml");
    std::fs::write(&alone, format!("{start}{oauth}"))?;
    let first = serve_with(&host, &alone, &key)?;
    // An answer shows that the daemon runs, and so takes a SIGTERM.
    answer(&chat(&host, "m-1", "tea")?)?;
    stop(first)?;
    let old = host.path("san-mateo.db");
    assert!(exists(&old), "san-mateo.db beside lg.db");

    // With durability: the rows move into the tenant, and the old file
    // stays under its new name.
    let durable = host.path("durable.toml");
    std::fs::write(&durable, format!("{start}{oauth}[durability]{rest}"))?;
    let second = serve_with(&host, &durable, &key)?;
    answer(&chat(&host, "m-2", "tea")?)?;
    stop(second)?;
    assert!(!exists(&old), "san-mateo.db moved");
    assert!(exists(&host.path("san-mateo.db.imported")));
    // Each start writes the integration again, but keeps its first time.
    // The same time in both files shows that the row moved.
    let made = "SELECT created_at FROM sm_integrations WHERE unique_key = 'google'";
    let tenant = rusqlite::Connection::open(host.path("fleet/mark.db"))?;
    let imported = rusqlite::Connection::open(host.path("san-mateo.db.imported"))?;
    let moved: i64 = tenant.query_row(made, [], |row| row.get(0))?;
    let first: i64 = imported.query_row(made, [], |row| row.get(0))?;
    assert_eq!(moved, first);
    Ok(())
}

#[test]
fn serve_refuses_an_old_fleet_section_and_the_tenant_flag() -> TestResult {
    let host = host()?;
    let old = std::fs::read_to_string(&host.config)?
        .replace("[durability]", "[fleet]\ntenants = [\"ana.toml\"]")
        .replace("[durability.replica]", "[fleet.replica]");
    let old_config = host.path("old.toml");
    std::fs::write(&old_config, old)?;
    let output = Command::new(LG)
        .arg("--socket")
        .arg(&host.socket)
        .args(["serve", "--model", "offline", "--config"])
        .arg(&old_config)
        .arg("--db")
        .arg(&host.db)
        .env("LG_LOG", "warn")
        .output()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("[fleet] is now [durability]"), "{stderr}");
    // The flag of the tenants is gone, so clap refuses it.
    let output = Command::new(LG)
        .args(["--tenant", "ana", "chat", "hi"])
        .env("LG_LOG", "warn")
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8(output.stderr)?.contains("--tenant"));
    Ok(())
}

/// The files under `dir`, as paths relative to it.
#[cfg(feature = "aletheia")]
fn files_under(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if let Ok(relative) = path.strip_prefix(base) {
                out.push(relative.display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

/// The AletheiaDB memory ships beside the tenant, and a new home brings it
/// back (ADR `aletheiadb-memory-is-durable`).
#[cfg(unix)]
#[cfg(feature = "aletheia")]
#[test]
fn the_aletheia_memory_ships_with_the_tenant_and_comes_back() -> TestResult {
    let host = host()?;
    // No backend: AletheiaDB is the default with durability too.
    let config =
        std::fs::read_to_string(&host.config)?.replace("[memory]\nbackend = \"sqlite\"\n", "");
    std::fs::write(&host.config, &config)?;
    let running = serve(&host)?;
    answer(&chat(&host, "m-1", "tea")?)?;
    stop(running)?;
    assert!(exists(&host.path("fleet/memory/mark.aletheia/data")));
    assert!(!exists(&host.path("memory.aletheia")));
    let replica = host.path("replica");
    let shipped = files_under(&replica.join("littleguy/tenants/mark/memory"));
    assert!(
        shipped.iter().any(|file| file.ends_with("manifest.json")),
        "no generation of the memory: {shipped:?}"
    );

    // A new home with the same replica restores the memory before it opens.
    let fresh = tempfile::tempdir()?;
    let other = Host {
        config: fresh.path().join("lg.toml"),
        db: fresh.path().join("lg.db"),
        socket: fresh.path().join("lg.sock"),
        dir: fresh,
    };
    std::fs::write(
        &other.config,
        format!(
            "owner = \"mark\"\n[ui]\nbind = \"127.0.0.1:0\"\n[durability]\nrestore_missing = true\n\
             [durability.replica]\npath = \"{}\"\n",
            replica.display()
        ),
    )?;
    let log = other.path("serve.log");
    let child = Command::new(LG)
        .arg("--socket")
        .arg(&other.socket)
        .arg("serve")
        .arg("--config")
        .arg(&other.config)
        .arg("--db")
        .arg(&other.db)
        .env("LG_LOG", "info")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log)?)
        .spawn()?;
    let running = Running(child);
    let deadline = Instant::now() + Duration::from_secs(60);
    while std::os::unix::net::UnixStream::connect(&other.socket).is_err() {
        if Instant::now() > deadline {
            return Err(format!("{} did not answer", other.socket.display()).into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The run of the first home came along: the id is a duplicate.
    assert_eq!(
        answer(&chat(&other, "m-1", "tea")?)?,
        "(already delivered) littleguy (offline): you said 'tea'"
    );
    stop(running)?;
    let text = std::fs::read_to_string(&log)?;
    assert!(
        text.contains("fleet database restored from its generations"),
        "the memory did not come back: {text}"
    );
    assert!(exists(&other.path("fleet/memory/mark.aletheia/data")));
    assert!(!text.contains("the memory does not open"), "{text}");
    // The port serves before the tenant database opens, so a page can say
    // what a slow open does (ADR `a-start-shows-its-steps`).
    let at = |words: &str| {
        text.find(words)
            .ok_or_else(|| format!("no `{words}`: {text}"))
    };
    let step = at("the open of the tenant database")?;
    assert!(at("the pages serve")? < step, "{text}");
    assert!(step < at("the tenant database is durable")?, "{text}");
    Ok(())
}

/// A restart reads the notes of the tenant, not a `memory.db` that is not
/// there. So `recall` keeps each note current.
#[cfg(unix)]
#[cfg(all(feature = "aletheia", feature = "notes"))]
#[test]
fn a_restart_keeps_the_notes_of_the_tenant_current() -> TestResult {
    let host = host()?;
    let config =
        std::fs::read_to_string(&host.config)?.replace("[memory]\nbackend = \"sqlite\"\n", "");
    std::fs::write(&host.config, &config)?;
    stop(serve(&host)?)?;
    littleguy_stores::SqliteStores::open_shared(host.path("fleet/mark.db"))?.write_note(
        "garden",
        "water the figs",
        1,
    )?;
    for start in 1..=2 {
        let running = serve(&host)?;
        let recall = Command::new(LG)
            .arg("--socket")
            .arg(&host.socket)
            .args(["recall", "water the figs", "--what", "notes"])
            .output()?;
        stop(running)?;
        let found = String::from_utf8(recall.stdout)?;
        assert!(found.contains("water the figs"), "start {start}: {found:?}");
        assert!(!found.contains("(not current)"), "start {start}: {found}");
        assert!(!exists(&host.path("memory.db")), "start {start}");
    }
    Ok(())
}

/// The first ship copies the whole runtime file, which holds the disk. So it
/// begins only once lg listens (ADR `a-start-leaves-the-disk-to-itself`).
#[test]
fn the_runtime_ships_only_once_lg_listens() -> TestResult {
    let host = host()?;
    let log = host.path("lg.log");
    let child = serve_command(&host)
        .env("LG_LOG", "info")
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&log)?)
        .stderr(std::fs::File::options().append(true).open(&log)?)
        .spawn()?;
    let running = Running(child);
    let deadline = Instant::now() + Duration::from_secs(60);
    let shipped = "the runtime starts to ship";
    let text = loop {
        let text = std::fs::read_to_string(&log)?;
        if text.contains(shipped) {
            break text;
        }
        if Instant::now() > deadline {
            return Err(format!("the runtime did not ship: {text}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    stop(running)?;
    let ships = text.find(shipped);
    let listens = text.find("littleguy is listening");
    assert!(listens.is_some() && listens < ships, "{text}");
    // The daemon gives the files back, so the stop closes them.
    let text = std::fs::read_to_string(&log)?;
    assert!(
        !text.contains("the durable files are still in use"),
        "{text}"
    );
    Ok(())
}

/// The workspace snapshots ship beside the runtime, and a new home brings
/// them back (ADR `the-workspace-ships-to-the-replica`).
#[test]
fn the_workspace_ships_with_the_runtime_and_comes_back() -> TestResult {
    let host = host()?;
    // A snapshot of the engine: a scope, then a generation and a digest.
    let name = format!("workspace/{}/{:016x}-{}", "a".repeat(64), 7, "b".repeat(64));
    let file = host.path(&name);
    std::fs::create_dir_all(file.parent().ok_or("the snapshot has no folder")?)?;
    std::fs::write(&file, "\"the files\"")?;
    let running = serve(&host)?;
    answer(&chat(&host, "m-1", "tea")?)?;
    stop(running)?;
    let shipped = host.path(&format!("replica/littleguy/tenants/mark/{name}"));
    assert_eq!(std::fs::read_to_string(shipped)?, "\"the files\"");

    let fresh = tempfile::tempdir()?;
    let other = Host {
        config: fresh.path().join("lg.toml"),
        db: fresh.path().join("lg.db"),
        socket: fresh.path().join("lg.sock"),
        dir: fresh,
    };
    let config = std::fs::read_to_string(&host.config)?
        .replace("[durability]\n", "[durability]\nrestore_missing = true\n");
    std::fs::write(&other.config, config)?;
    let running = serve(&other)?;
    assert_eq!(std::fs::read_to_string(other.path(&name))?, "\"the files\"");
    stop(running)?;
    Ok(())
}

/// What the owner says in the tests of the file modes. A file that holds
/// it holds the turns of the owner.
const SENTINEL: &str = "SENTINEL-PIN-4417";

/// Sets the mode of `path`.
fn set_mode(path: &Path, mode: u32) -> TestResult {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// Opens each folder and file under `dir` to every user, as a daemon
/// before the private modes left them.
fn open_to_all(dir: &Path) -> TestResult {
    set_mode(dir, 0o755)?;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let kind = std::fs::symlink_metadata(&path)?.file_type();
        if kind.is_dir() {
            open_to_all(&path)?;
        } else if kind.is_file() {
            set_mode(&path, 0o644)?;
        }
    }
    Ok(())
}

/// The files under `dir` that another user of the machine reads: each
/// folder on the way lets that user in, and the file has a read bit for
/// the group or for the other users.
fn read_by_others(dir: &Path) -> TestResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    if std::fs::metadata(dir)?.permissions().mode() & 0o011 == 0 {
        return Ok(found);
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        // A file of SQLite can go while the daemon runs.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            found.extend(read_by_others(&path)?);
        } else if meta.is_file() && meta.permissions().mode() & 0o044 != 0 {
            found.push(path);
        }
    }
    Ok(found)
}

/// Whether some file under `dir` holds the sentinel.
fn holds_sentinel(dir: &Path) -> TestResult<bool> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let holds = if path.is_dir() {
            holds_sentinel(&path)?
        } else {
            path.is_file()
                && std::fs::read(&path)?
                    .windows(SENTINEL.len())
                    .any(|window| window == SENTINEL.as_bytes())
        };
        if holds {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The files in `read` that hold what the owner says or knows: each
/// database with its log, and each object of the replica.
fn of_the_owner(read: Vec<PathBuf>) -> Vec<PathBuf> {
    read.into_iter()
        .filter(|path| {
            let name = path.display().to_string();
            [".db", ".db-wal", ".db-shm"]
                .iter()
                .any(|end| name.ends_with(end))
                || name.contains(".db.imported")
                || name.contains("/replica/")
                || name.contains(".aletheia/")
        })
        .collect()
}

/// A host whose data folder and replica are not there yet, in a folder
/// that lets every user in.
/// `memory` is the `[memory]` section, or empty, and `durability` holds the
/// keys of `[durability]`.
fn host_in_an_open_home(memory: &str, durability: &str) -> TestResult<Host> {
    let mut host = host()?;
    set_mode(host.dir.path(), 0o755)?;
    let data = host.path("data");
    std::fs::write(
        &host.config,
        format!(
            "owner = \"mark\"\n[ui]\nbind = \"127.0.0.1:0\"\n{memory}[durability]\n{durability}\
             [durability.replica]\npath = \"{}\"\n",
            host.path("replica").display()
        ),
    )?;
    host.db = data.join("lg.db");
    host.socket = data.join("lg.sock");
    Ok(host)
}

/// The socket lets only the owner in, so the durable files beside it and
/// their replica let no other user in either.
#[cfg(unix)]
#[test]
fn another_user_reads_no_durable_file_after_the_first_start() -> TestResult {
    let host = host_in_an_open_home("", "")?;
    let running = serve(&host)?;
    answer(&chat(&host, "m-1", &format!("my PIN is {SENTINEL}"))?)?;
    let live = of_the_owner(read_by_others(host.dir.path())?);
    stop(running)?;
    assert!(holds_sentinel(&host.path("data"))?, "the files hold a turn");
    // The replica keeps each snapshot in gzip, so its bytes show no text.
    let shipped = host.path("replica/littleguy/tenants/mark/harvest");
    assert!(exists(&shipped), "the turns shipped");
    let after = of_the_owner(read_by_others(host.dir.path())?);
    assert!(
        live.is_empty() && after.is_empty(),
        "another user reads the turns while lg serve runs {live:#?} and after it {after:#?}"
    );
    // The folder that the owner chose for the replica stays open.
    let shared = std::fs::metadata(host.path("replica"))?.permissions();
    assert_ne!(shared.mode() & 0o055, 0, "the replica folder of the owner");
    Ok(())
}

/// The owner made the folders, and an older daemon left its files in them
/// open to every user. The next start takes the files back, and so does a
/// start that restores them from the replica.
#[test]
fn a_start_takes_back_the_durable_files_that_another_user_could_read() -> TestResult {
    let host = host_in_an_open_home(
        "[memory]\nbackend = \"sqlite\"\n",
        "restore_missing = true\n",
    )?;
    let data = host.path("data");
    for folder in [&data, &data.join("fleet"), &host.path("replica")] {
        std::fs::create_dir(folder)?;
        set_mode(folder, 0o755)?;
    }
    let first = serve(&host)?;
    answer(&chat(&host, "m-1", &format!("my PIN is {SENTINEL}"))?)?;
    stop(first)?;
    // Two stores that moved into the tenant before.
    for old in ["memory.db.imported", "memory.db.imported.2"] {
        std::fs::write(data.join(old), SENTINEL)?;
    }
    open_to_all(&data)?;
    open_to_all(&host.path("replica"))?;

    let second = serve(&host)?;
    answer(&chat(&host, "m-2", "hello")?)?;
    let live = of_the_owner(read_by_others(host.dir.path())?);
    stop(second)?;
    assert_eq!(live, Vec::<PathBuf>::new(), "open files of an older daemon");

    // A new volume: the owner made the folder of the tenant again.
    std::fs::remove_dir_all(data.join("fleet"))?;
    std::fs::create_dir(data.join("fleet"))?;
    set_mode(&data.join("fleet"), 0o755)?;
    let third = serve(&host)?;
    let again = answer(&chat(&host, "m-1", &format!("my PIN is {SENTINEL}"))?)?;
    assert!(again.starts_with("(already delivered)"), "{again}");
    let live = of_the_owner(read_by_others(host.dir.path())?);
    stop(third)?;
    assert_eq!(live, Vec::<PathBuf>::new(), "restored files");
    Ok(())
}
