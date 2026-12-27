//! How full the machine is: memory, cores, waits, databases and the disk.

#[cfg(feature = "disk")]
use std::path::PathBuf;
#[cfg(feature = "disk")]
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use littleguy_stores::sql_profile::{DbName, DbStat, pressure::Stall};
use opentelemetry::KeyValue;
use opentelemetry::metrics::Meter;

#[cfg(feature = "disk")]
use super::locked;

/// The folder whose disk the gauges measure.
#[cfg(feature = "disk")]
type Folder = Mutex<Option<PathBuf>>;

#[cfg(feature = "disk")]
static FOLDER: LazyLock<Arc<Folder>> = LazyLock::new(Arc::default);

/// The resident memory of the process of `status`, the text of
/// `/proc/self/status`, in bytes.
fn resident(status: &str) -> Option<u64> {
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    kib.checked_mul(1024)
}

/// The time that the process of `stat`, the text of `/proc/self/stat`, ran
/// in user mode and in the kernel.
///
/// The fields count hundredths of a second: Linux fixes the unit for user
/// space on each platform that lg builds for. The name of the program can
/// hold spaces, so the fields count from the last parenthesis.
fn cpu(stat: &str) -> Option<(Duration, Duration)> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace().skip(11);
    let mut next = || -> Option<Duration> {
        let ticks: u64 = fields.next()?.parse().ok()?;
        Some(Duration::from_millis(ticks.saturating_mul(10)))
    };
    Some((next()?, next()?))
}

/// The memory and the cores of the process, and the waits of the machine.
/// A system with no `/proc` sends none.
fn process_gauges(meter: &Meter) {
    let _ = meter
        .u64_observable_gauge("process.memory.usage")
        .with_unit("By")
        .with_description("The memory of the process that is in RAM")
        .with_callback(|gauge| {
            if let Some(bytes) = std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|text| resident(&text))
            {
                gauge.observe(bytes, &[]);
            }
        })
        .build();
    let _ = meter
        .f64_observable_counter("process.cpu.time")
        .with_unit("s")
        .with_description("The time that the process ran on a core")
        .with_callback(|counter| {
            if let Some((user, system)) = std::fs::read_to_string("/proc/self/stat")
                .ok()
                .and_then(|text| cpu(&text))
            {
                counter.observe(user.as_secs_f64(), &[KeyValue::new("cpu.mode", "user")]);
                counter.observe(system.as_secs_f64(), &[KeyValue::new("cpu.mode", "system")]);
            }
        })
        .build();
    let _ = meter
        .f64_observable_counter("lg.stall.time")
        .with_unit("s")
        .with_description("The time that some task of the machine waited for a resource")
        .with_callback(|counter| {
            if let Some(stall) = Stall::now() {
                for (resource, waited) in [
                    ("cpu", stall.cpu),
                    ("disk", stall.io),
                    ("memory", stall.memory),
                ] {
                    counter.observe(
                        waited.as_secs_f64(),
                        &[KeyValue::new("lg.resource", resource)],
                    );
                }
            }
        })
        .build();
}

/// The connection of each database: the calls, their waits and their holds.
fn database_gauges(meter: &Meter) {
    let seconds = |name: &'static str, what: &'static str, value: fn(&DbStat) -> Duration| {
        let _ = meter
            .f64_observable_counter(name)
            .with_unit("s")
            .with_description(what)
            .with_callback(move |counter| {
                for (db, stat) in databases() {
                    counter.observe(
                        value(&stat).as_secs_f64(),
                        &[KeyValue::new("lg.db", db.as_str())],
                    );
                }
            })
            .build();
    };
    seconds(
        "lg.db.wait.time",
        "The time that store calls waited for the connection",
        |stat| stat.waited,
    );
    seconds(
        "lg.db.held.time",
        "The time that store calls held the connection",
        |stat| stat.held,
    );
    let _ = meter
        .u64_observable_counter("lg.db.calls")
        .with_description("The store calls")
        .with_callback(|counter| {
            for (db, stat) in databases() {
                counter.observe(stat.calls, &[KeyValue::new("lg.db", db.as_str())]);
            }
        })
        .build();
}

fn databases() -> Vec<(DbName, DbStat)> {
    littleguy_stores::sql_profile::global().dbs()
}

#[cfg(feature = "disk")]
fn disk_gauges(meter: &Meter, folder: &Arc<Folder>) {
    use crate::disk::sweep::{Space, space};
    let bytes = |name: &'static str, what: &'static str, value: fn(&Space) -> u64| {
        let folder = Arc::clone(folder);
        let _ = meter
            .u64_observable_gauge(name)
            .with_unit("By")
            .with_description(what)
            .with_callback(move |gauge| {
                let path = locked(&folder).clone();
                if let Some(space) = path.and_then(|path| space(&path).ok()) {
                    gauge.observe(value(&space), &[]);
                }
            })
            .build();
    };
    bytes(
        "lg.disk.free",
        "The free bytes of the disk of the data",
        |space| space.free,
    );
    bytes(
        "lg.disk.size",
        "The size of the disk of the data",
        |space| space.total,
    );
}

pub(super) fn start(meter: &Meter) {
    process_gauges(meter);
    database_gauges(meter);
    #[cfg(feature = "disk")]
    disk_gauges(meter, &FOLDER);
}

/// Measures the disk that holds `path`.
#[cfg(feature = "disk")]
pub fn watch_disk(path: PathBuf) {
    *locked(&FOLDER) = Some(path);
}

#[cfg(test)]
mod tests {
    use super::super::testing::{metrics_of, points};
    use super::*;

    #[test]
    fn the_memory_and_the_cores_come_from_proc() {
        assert_eq!(
            resident("Name:\tlg\nVmPeak:\t  900 kB\nVmRSS:\t    2048 kB\n"),
            Some(2048 * 1024)
        );
        assert_eq!(resident("Name:\tlg\n"), None);
        // The name of a program can hold a space and a parenthesis.
        let stat = "42 (lg (x) y) S 1 42 42 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 9 0 1 2 3";
        assert_eq!(
            cpu(stat),
            Some((Duration::from_millis(2500), Duration::from_millis(500)))
        );
        assert_eq!(cpu("42 (lg) S 1"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_process_reports_its_memory_and_its_cores() {
        let metrics = metrics_of(process_gauges);
        assert_eq!(points(&metrics, "process.memory.usage").len(), 1);
        assert_eq!(points(&metrics, "process.cpu.time").len(), 2);
    }

    #[cfg(feature = "disk")]
    #[test]
    fn the_disk_reports_once_its_path_is_known() {
        let of = |path: Option<PathBuf>| {
            metrics_of(|meter| disk_gauges(meter, &Arc::new(Mutex::new(path))))
        };
        assert_eq!(points(&of(None), "lg.disk.free"), [""; 0]);
        let known = of(Some(std::env::temp_dir()));
        assert_eq!(points(&known, "lg.disk.free").len(), 1);
        assert_eq!(points(&known, "lg.disk.size").len(), 1);
    }
}
