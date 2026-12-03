//! One `lg serve` serves two owners, each in its own tenant (ADR 0048).
//!
//! The test runs `lg serve` as a child process with a fleet of two owners.
//! `lg chat` and `lg --tenant ana chat` talk to the daemon of each owner.
//! A SIGTERM then stops the host, and the files of each tenant stay apart.
#![cfg(feature = "fleet")]

use std::error::Error;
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
             [fleet]\ntenants = [\"ana.toml\"]\n[fleet.replica]\npath = \"{}\"\n",
            dir.path().join("replica").display()
        ),
    )?;
    std::fs::write(dir.path().join("ana.toml"), "owner = \"ana\"\n")?;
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

/// Starts `lg serve` and waits until the socket of each owner answers.
fn serve(host: &Host, sockets: &[PathBuf]) -> TestResult<Running> {
    serve_with(host, &host.config, sockets, &[])
}

/// [`serve`] with the config file `config` and the variables `vars`.
fn serve_with(
    host: &Host,
    config: &Path,
    sockets: &[PathBuf],
    vars: &[(&str, &str)],
) -> TestResult<Running> {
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
    for socket in sockets {
        while std::os::unix::net::UnixStream::connect(socket).is_err() {
            if Instant::now() > deadline {
                return Err(format!("{} did not answer", socket.display()).into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(running)
}

/// `lg chat` on the host socket, as `tenant` when it is set.
fn chat(host: &Host, tenant: Option<&str>, id: &str, text: &str) -> TestResult<Output> {
    let mut command = Command::new(LG);
    command.arg("--socket").arg(&host.socket);
    if let Some(tenant) = tenant {
        command.args(["--tenant", tenant]);
    }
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
fn one_host_serves_two_owners_each_in_its_own_tenant() -> TestResult {
    let host = host()?;
    let ana_socket = host.path("tenants/ana.sock");
    let running = serve(&host, &[host.socket.clone(), ana_socket.clone()])?;

    let mark = chat(&host, None, "m-1", "tea")?;
    assert_eq!(answer(&mark)?, "littleguy (offline): you said 'tea'");
    let ana = chat(&host, Some("ana"), "m-1", "coffee")?;
    assert_eq!(answer(&ana)?, "littleguy (offline): you said 'coffee'");
    // The same message id on the other tenant is a new message there, and
    // a duplicate on its own.
    let again = chat(&host, Some("ana"), "m-1", "coffee")?;
    assert_eq!(
        answer(&again)?,
        "(already delivered) littleguy (offline): you said 'coffee'"
    );
    // An owner that the host does not serve has no socket.
    let bo = chat(&host, Some("bo"), "m-1", "hi")?;
    assert!(!bo.status.success());
    let stderr = String::from_utf8(bo.stderr)?;
    assert!(stderr.contains("tenants/bo.sock"), "{stderr}");
    // A name that is no tenant name never becomes a path.
    let bad = chat(&host, Some("../x"), "m-1", "hi")?;
    assert!(String::from_utf8(bad.stderr)?.contains("not a tenant name"));
    // A second host on the same fleet stops at its start.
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

    // Each owner has its own tenant database and its own runtime.
    for name in ["mark", "ana"] {
        assert!(exists(&host.path(&format!("fleet/{name}.db"))), "{name}.db");
        assert!(
            exists(&host.path(&format!("fleet/{name}.harvest.db"))),
            "{name}.harvest.db"
        );
    }
    // The runtime of the host owner lives in the fleet, not in `lg.db`.
    assert!(!exists(&host.db), "lg.db is still the runtime");
    // Each tenant keeps its other files in its own home.
    assert!(exists(&host.path("tenants/ana")), "the home of ana");
    // The sockets go with the daemons.
    assert!(!exists(&ana_socket));
    Ok(())
}

#[test]
fn an_f1_host_moves_its_runtime_into_the_fleet_and_keeps_its_runs() -> TestResult {
    let host = host()?;
    // F1: one owner, the runtime in `lg.db`.
    let f1 = std::fs::read_to_string(&host.config)?.replace("tenants = [\"ana.toml\"]\n", "");
    let f1_config = host.path("f1.toml");
    std::fs::write(&f1_config, f1)?;
    let first = Command::new(LG)
        .arg("--socket")
        .arg(&host.socket)
        .arg("serve")
        .arg("--config")
        .arg(&f1_config)
        .arg("--db")
        .arg(&host.db)
        .env("LG_LOG", "warn")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    let first = Running(first);
    let deadline = Instant::now() + Duration::from_secs(60);
    while std::os::unix::net::UnixStream::connect(&host.socket).is_err() {
        if Instant::now() > deadline {
            return Err("lg serve did not start".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        answer(&chat(&host, None, "m-1", "tea")?)?,
        "littleguy (offline): you said 'tea'"
    );
    stop(first)?;
    // A runtime that stays in `lg.db` stands for the F1 layout.
    let harvest = host.path("fleet/mark.harvest.db");
    std::fs::rename(&harvest, &host.db)?;

    // F2: the same host, now with a second owner.
    let running = serve(&host, &[host.socket.clone(), host.path("tenants/ana.sock")])?;
    // The run of the first life came along: the id is a duplicate.
    assert_eq!(
        answer(&chat(&host, None, "m-1", "tea")?)?,
        "(already delivered) littleguy (offline): you said 'tea'"
    );
    stop(running)?;
    assert!(exists(&harvest));
    assert!(!exists(&host.db));
    Ok(())
}

/// The OAuth connections of the host owner move into its tenant at the
/// first start on a fleet.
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
    let fleet = std::fs::read_to_string(&host.config)?.replace("tenants = [\"ana.toml\"]\n", "");
    let (start, rest) = fleet
        .split_once("[fleet]")
        .ok_or("no [fleet] in the config")?;
    // Before the fleet: San Mateo keeps its rows in san-mateo.db.
    let alone = host.path("alone.toml");
    std::fs::write(&alone, format!("{start}{oauth}"))?;
    let first = serve_with(&host, &alone, std::slice::from_ref(&host.socket), &key)?;
    // An answer shows that the daemon runs, and so takes a SIGTERM.
    answer(&chat(&host, None, "m-1", "tea")?)?;
    stop(first)?;
    let old = host.path("san-mateo.db");
    assert!(exists(&old), "san-mateo.db beside lg.db");

    // On the fleet: the rows move into the tenant, and the old file stays
    // under its new name.
    let on_fleet = host.path("fleet.toml");
    std::fs::write(&on_fleet, format!("{start}{oauth}[fleet]{rest}"))?;
    let second = serve_with(&host, &on_fleet, std::slice::from_ref(&host.socket), &key)?;
    answer(&chat(&host, None, "m-2", "tea")?)?;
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
fn serve_refuses_the_tenant_flag() -> TestResult {
    let host = host()?;
    let output = Command::new(LG)
        .args(["--tenant", "ana", "serve", "--config"])
        .arg(&host.config)
        .env("LG_LOG", "warn")
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8(output.stderr)?.contains("drop --tenant"));
    Ok(())
}
