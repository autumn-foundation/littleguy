use super::*;

/// A replicated file: WAL mode, and no checkpoint of its own.
struct Db {
    _dir: tempfile::TempDir,
    path: PathBuf,
    writer: Connection,
}

impl Db {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.harvest.db");
        let writer = Connection::open(&path).unwrap();
        writer
            .query_row("PRAGMA journal_mode = wal", [], |_| Ok(()))
            .unwrap();
        writer
            .execute_batch("PRAGMA wal_autocheckpoint = 0; CREATE TABLE t (v BLOB);")
            .unwrap();
        Self {
            _dir: dir,
            path,
            writer,
        }
    }

    /// Commits a row of `bytes` bytes.
    fn write(&self, bytes: u64) {
        self.writer
            .execute(
                "INSERT INTO t VALUES (zeroblob(?1))",
                [i64::try_from(bytes).unwrap()],
            )
            .unwrap();
    }

    fn wal(&self) -> Vec<u8> {
        std::fs::read(WalSteps::new(&self.path).wal).unwrap()
    }

    /// The salts of the WAL. They change when the WAL starts over.
    fn salts(&self) -> Vec<u8> {
        self.wal()[16..24].to_vec()
    }

    /// The checkpoint of the replicator: whether it was blocked.
    fn truncate(&self) -> bool {
        let conn = crate::connect_shared(&self.path).unwrap();
        conn.busy_timeout(Duration::ZERO).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .unwrap()
    }
}

#[test]
fn a_small_wal_makes_no_step() {
    let db = Db::new();
    let mut steps = WalSteps::new(&db.path);
    db.write(STEP_BYTES / 2);
    assert_eq!(steps.poll().unwrap(), None);
    db.write(1);
    assert_eq!(steps.poll().unwrap(), None);
    assert!(steps.open.is_none(), "it opened a connection for nothing");
}

#[test]
fn a_file_that_does_not_exist_makes_no_step() {
    let mut steps = WalSteps::new(Path::new("/nowhere/a.db"));
    assert_eq!(steps.poll().unwrap(), None);
    steps.release().unwrap();
}

/// The reason for the pin: a checkpoint of the whole WAL makes the next
/// writer start it over, and the replicator loses its place.
#[test]
fn a_fold_of_the_whole_wal_starts_it_over() {
    let db = Db::new();
    db.write(STEP_BYTES);
    let salts = db.salts();
    let conn = crate::connect_shared(&db.path).unwrap();
    conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))
        .unwrap();
    db.write(1);
    assert_ne!(db.salts(), salts);
}

#[test]
fn a_fold_waits_for_a_commit_behind_its_pin_and_the_wal_goes_on() {
    let db = Db::new();
    let mut steps = WalSteps::new(&db.path);
    db.write(STEP_BYTES);
    let salts = db.salts();
    for _ in 0..3 {
        assert_eq!(steps.poll().unwrap(), None, "no commit came after the pin");
    }
    db.write(1);
    let step = steps.poll().unwrap().expect("a fold");
    assert!(step.folded > STEP_BYTES / 4096, "{step:?}");
    assert!(step.folded < step.frames, "{step:?}");

    let before = db.wal().len();
    db.write(1);
    assert_eq!(db.salts(), salts, "the WAL started over");
    assert!(db.wal().len() > before);
}

/// Each step folds only what is new, and little stays for the replicator.
#[test]
fn the_steps_follow_a_growing_wal() {
    let db = Db::new();
    let mut steps = WalSteps::new(&db.path);
    let salts = db.salts();
    let mut last = 0;
    let mut folds = 0;
    for _ in 0..128 {
        db.write(128 << 10);
        if let Some(step) = steps.poll().unwrap() {
            assert!(step.folded > last && step.folded < step.frames, "{step:?}");
            last = step.folded;
            folds += 1;
        }
    }
    assert!((5..=8).contains(&folds), "{folds} folds of 16 MiB");
    assert_eq!(db.salts(), salts);
    let left = u64::try_from(db.wal().len()).unwrap() - steps.folded;
    assert!(left < STEP_BYTES + (1 << 20), "{left} bytes are left");
}

#[test]
fn the_replicator_truncates_after_a_release_and_the_steps_start_over() {
    let db = Db::new();
    let mut steps = WalSteps::new(&db.path);
    db.write(STEP_BYTES);
    db.write(1);
    steps.poll().unwrap();
    assert!(db.truncate(), "a pin blocks the replicator");
    steps.release().unwrap();
    assert!(!db.truncate());

    assert_eq!(steps.poll().unwrap(), None);
    db.write(STEP_BYTES);
    assert_eq!(steps.poll().unwrap(), None);
    db.write(1);
    assert!(steps.poll().unwrap().is_some());
    let rows: i64 = db
        .writer
        .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 4);
    let sound: String = db
        .writer
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sound, "ok");
}

/// A pin that the file does not take fails the poll, and the next poll
/// starts over.
#[test]
fn a_failed_poll_starts_over() {
    let db = Db::new();
    let mut steps = WalSteps::new(&db.path);
    db.write(STEP_BYTES);
    steps.poll().unwrap();
    // The read of the pin ends behind the back of the steps.
    let open = steps.open.as_ref().unwrap();
    open.pin.execute_batch("ROLLBACK").unwrap();
    assert!(steps.release().is_err());
    assert!(steps.open.is_none());
    assert_eq!(steps.poll().unwrap(), None);
    db.write(1);
    assert!(steps.poll().unwrap().is_some());
}
