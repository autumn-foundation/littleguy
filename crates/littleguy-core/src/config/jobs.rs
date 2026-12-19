//! The limits of a sandbox run, and the `[jobs]` section (ADR
//! `background-jobs`).
//!
//! `[sandbox.limits]` sets the limits of each `run_code` and `run_script`
//! call. `[jobs]` turns on the jobs that run outside a turn, with limits
//! of their own. Each limit is optional. A missing key keeps the value of
//! the engine, or the job default.

use schemars::JsonSchema;
use serde::Deserialize;

use super::{ConfigError, SandboxConfig};

/// The jobs that run at once when `[jobs]` names no `running`.
pub const DEFAULT_JOBS_RUNNING: u32 = 2;

/// The most jobs that may run at once.
pub const MAX_JOBS_RUNNING: u32 = 16;

/// The largest memory or file limit, in MiB: 1 PiB. The engine refuses a
/// larger one, because it could reach the value that removes the limit.
pub const MAX_LIMIT_MIB: u64 = 1 << 30;

/// The longest wall clock limit, in seconds: one year, the `MAX_TIMEOUT`
/// of the engine.
pub const MAX_LIMIT_TIMEOUT_SECS: u64 = 365 * 24 * 60 * 60;

/// The largest CPU limit, in seconds: `u32::MAX`. The engine refuses a
/// larger one. The hard CPU rlimit is one second more, so it could reach
/// `RLIM_INFINITY`.
pub const MAX_LIMIT_CPU_SECS: u64 = 0xFFFF_FFFF;

/// The most open files of one process: the Linux default of
/// `fs.nr_open`. The engine refuses more, because `setrlimit` fails.
pub const MAX_LIMIT_OPEN_FILES: u32 = 1 << 20;

/// The fewest open files of one process. With fewer, a runtime cannot
/// start, so the engine refuses them.
pub const MIN_LIMIT_OPEN_FILES: u32 = 64;

/// The most output of each stream, in KiB. The engine refuses more,
/// because the largest outcome must fit one guest frame of 64 MiB.
pub const MAX_LIMIT_OUTPUT_KIB: u64 = 1797;

/// The limits of one sandbox run. Each key is optional.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunLimits {
    /// The wall clock of the run, in seconds.
    #[schemars(range(min = 1, max = MAX_LIMIT_TIMEOUT_SECS))]
    pub timeout_secs: Option<u64>,
    /// The CPU time of the run, in seconds. With a cgroup, every process of
    /// the run shares it. Without one, each process gets it.
    #[schemars(range(min = 1, max = MAX_LIMIT_CPU_SECS))]
    pub cpu_secs: Option<u64>,
    /// The memory of the run, in MiB.
    #[schemars(range(min = 1, max = MAX_LIMIT_MIB))]
    pub memory_mib: Option<u64>,
    /// The size of one file that the code writes, in MiB.
    #[schemars(range(min = 1, max = MAX_LIMIT_MIB))]
    pub file_mib: Option<u64>,
    /// The processes and threads that the code can have at one time.
    #[schemars(range(min = 1))]
    pub processes: Option<u32>,
    /// The open files of one process.
    #[schemars(range(min = MIN_LIMIT_OPEN_FILES, max = MAX_LIMIT_OPEN_FILES))]
    pub open_files: Option<u32>,
    /// The bytes of stdout, and separately of stderr, that the outcome
    /// keeps, in KiB.
    #[schemars(range(min = 1, max = MAX_LIMIT_OUTPUT_KIB))]
    pub output_kib: Option<u64>,
}

impl RunLimits {
    /// Each key as a name, a value, and the least and the most that the
    /// engine accepts, in one order. `u64::MAX` means no upper bound.
    fn keys(&self) -> [(&'static str, Option<u64>, u64, u64); 7] {
        [
            ("timeout_secs", self.timeout_secs, 1, MAX_LIMIT_TIMEOUT_SECS),
            ("cpu_secs", self.cpu_secs, 1, MAX_LIMIT_CPU_SECS),
            ("memory_mib", self.memory_mib, 1, MAX_LIMIT_MIB),
            ("file_mib", self.file_mib, 1, MAX_LIMIT_MIB),
            ("processes", self.processes.map(u64::from), 1, u64::MAX),
            (
                "open_files",
                self.open_files.map(u64::from),
                u64::from(MIN_LIMIT_OPEN_FILES),
                u64::from(MAX_LIMIT_OPEN_FILES),
            ),
            ("output_kib", self.output_kib, 1, MAX_LIMIT_OUTPUT_KIB),
        ]
    }

    /// Checks that each key is from the least to the most that the engine
    /// accepts.
    fn check(&self, what: &str) -> Result<(), String> {
        for (key, value, min, max) in self.keys() {
            match value {
                Some(0) => {
                    return Err(format!(
                        "{what} {key} is 0; leave it out to keep the default"
                    ));
                }
                Some(value) if value < min => {
                    return Err(format!(
                        "{what} {key} is {value}, below the engine bound of {min}"
                    ));
                }
                Some(value) if value > max => {
                    return Err(format!(
                        "{what} {key} is {value}, above the engine bound of {max}"
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// The `[sandbox.limits]` section: the limits of each `run_code` and
/// `run_script` call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SandboxLimits {
    /// What a call gets when it asks for nothing. A missing key keeps the
    /// engine default.
    #[serde(default)]
    pub default: RunLimits,
    /// The most that a call can ask for. A missing key keeps the engine
    /// maximum.
    #[serde(default)]
    pub max: RunLimits,
}

impl SandboxLimits {
    /// Checks each key, and that no `default` passes its `max`.
    ///
    /// # Errors
    ///
    /// Returns a `Sandbox` error that names the first bad key.
    pub fn check(&self) -> Result<(), ConfigError> {
        self.default
            .check("default")
            .map_err(ConfigError::Sandbox)?;
        self.max.check("max").map_err(ConfigError::Sandbox)?;
        for ((key, default, ..), (_, max, ..)) in
            self.default.keys().into_iter().zip(self.max.keys())
        {
            if let (Some(default), Some(max)) = (default, max)
                && default > max
            {
                return Err(ConfigError::Sandbox(format!(
                    "limits default {key} is {default}, above its max of {max}"
                )));
            }
        }
        Ok(())
    }
}

/// The jobs that run outside a turn (ADR `background-jobs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobsConfig {
    /// The most jobs that run at once.
    pub running: u32,
    /// The limits of each job. A missing key keeps the job default.
    pub limits: RunLimits,
}

/// The `[jobs]` section as the file holds it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawJobs {
    /// The most jobs that run at once, from 1 to 16.
    #[schemars(range(min = 1, max = MAX_JOBS_RUNNING))]
    running: Option<u32>,
    /// The limits of each job. A job may ask for a shorter timeout, never a
    /// longer one. A missing key keeps the job default: one hour, four
    /// hours of CPU, 4 GiB of memory and of one file, 1024 processes,
    /// 65536 open files and 1 MiB of each output stream.
    #[serde(default)]
    limits: RunLimits,
}

/// Checks the jobs section against the sandbox section.
pub(super) fn jobs(
    raw: &RawJobs,
    sandbox: Option<&SandboxConfig>,
) -> Result<JobsConfig, ConfigError> {
    if sandbox.is_none() {
        return Err(ConfigError::Jobs(String::from(
            "jobs run in the sandbox, so they need a [sandbox] section",
        )));
    }
    let running = raw.running.unwrap_or(DEFAULT_JOBS_RUNNING);
    if !(1..=MAX_JOBS_RUNNING).contains(&running) {
        return Err(ConfigError::Jobs(format!(
            "running is {running}, not from 1 to {MAX_JOBS_RUNNING}"
        )));
    }
    raw.limits.check("limits").map_err(ConfigError::Jobs)?;
    Ok(JobsConfig {
        running,
        limits: raw.limits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<crate::Config, ConfigError> {
        crate::Config::parse(text)
    }

    const SANDBOX: &str = "owner = \"mark\"\n[sandbox]\nbackend = \"process\"\n";

    #[test]
    fn sandbox_limits_default_to_none() {
        let config = parse(SANDBOX).unwrap();
        assert_eq!(config.sandbox.unwrap().limits, SandboxLimits::default());
    }

    #[test]
    fn sandbox_limits_parse() {
        let config = parse(&format!(
            "{SANDBOX}[sandbox.limits]\ndefault = {{ timeout_secs = 60, file_mib = 128 }}\n\
             max = {{ timeout_secs = 600, cpu_secs = 2400 }}\n"
        ))
        .unwrap();
        let limits = config.sandbox.unwrap().limits;
        assert_eq!(limits.default.timeout_secs, Some(60));
        assert_eq!(limits.default.file_mib, Some(128));
        assert_eq!(limits.max.timeout_secs, Some(600));
        assert_eq!(limits.max.cpu_secs, Some(2400));
        assert_eq!(limits.max.memory_mib, None);
    }

    #[test]
    fn a_default_above_its_max_fails() {
        let error = parse(&format!(
            "{SANDBOX}[sandbox.limits]\ndefault = {{ timeout_secs = 900 }}\n\
             max = {{ timeout_secs = 600 }}\n"
        ))
        .unwrap_err();
        assert!(error.to_string().contains("timeout_secs is 900"), "{error}");
    }

    #[test]
    fn a_zero_limit_fails() {
        let error = parse(&format!(
            "{SANDBOX}[sandbox.limits]\nmax = {{ processes = 0 }}\n"
        ))
        .unwrap_err();
        assert!(error.to_string().contains("max processes is 0"), "{error}");
    }

    /// Each section that holds limits: the table, the section of the error
    /// and the prefix of the key in the error.
    const SECTIONS: [(&str, &str, &str); 3] = [
        ("[sandbox.limits]\nmax", "sandbox", "max"),
        ("[sandbox.limits]\ndefault", "sandbox", "default"),
        ("[jobs]\nlimits", "jobs", "limits"),
    ];

    /// Each key with an engine bound: the least and the most value that the
    /// engine accepts.
    const BOUNDS: [(&str, u64, u64); 6] = [
        ("timeout_secs", 1, 31_536_000),
        ("cpu_secs", 1, 4_294_967_295),
        ("memory_mib", 1, 1 << 30),
        ("file_mib", 1, 1 << 30),
        ("open_files", 64, 1 << 20),
        ("output_kib", 1, 1797),
    ];

    /// A config with `key` set to `value` in `section`.
    fn limit(section: &str, key: &str, value: u64) -> String {
        format!("{SANDBOX}{section} = {{ {key} = {value} }}\n")
    }

    #[test]
    fn a_limit_at_each_engine_bound_passes() {
        for (key, min, max) in BOUNDS {
            for (section, _, _) in SECTIONS {
                for value in [min, max] {
                    let text = limit(section, key, value);
                    assert!(parse(&text).is_ok(), "{text}");
                }
            }
        }
    }

    #[test]
    fn a_limit_past_each_engine_bound_fails_and_names_the_key() {
        for (key, min, max) in BOUNDS {
            for (section, what, prefix) in SECTIONS {
                for value in [min - 1, max + 1] {
                    let error = parse(&limit(section, key, value)).unwrap_err().to_string();
                    assert!(error.starts_with(&format!("the {what} section")), "{error}");
                    assert!(
                        error.contains(&format!("{prefix} {key} is {value}")),
                        "{error}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_i64_max_limit_fails() {
        for key in ["timeout_secs", "cpu_secs"] {
            let text = limit("[jobs]\nlimits", key, i64::MAX.unsigned_abs());
            let error = parse(&text).unwrap_err().to_string();
            assert!(error.contains(key), "{error}");
        }
    }

    #[test]
    fn an_unknown_limit_fails() {
        assert!(
            parse(&format!(
                "{SANDBOX}[sandbox.limits]\nmax = {{ disk_mib = 1 }}\n"
            ))
            .is_err()
        );
    }

    #[test]
    fn jobs_need_a_sandbox() {
        let error = parse("owner = \"mark\"\n[jobs]\n").unwrap_err();
        assert!(error.to_string().contains("[sandbox]"), "{error}");
    }

    #[test]
    fn jobs_default_to_two_running() {
        let config = parse(&format!("{SANDBOX}[jobs]\n")).unwrap();
        assert_eq!(
            config.jobs,
            Some(JobsConfig {
                running: DEFAULT_JOBS_RUNNING,
                limits: RunLimits::default(),
            })
        );
    }

    #[test]
    fn jobs_take_limits() {
        let config = parse(&format!(
            "{SANDBOX}[jobs]\nrunning = 4\nlimits = {{ timeout_secs = 7200, memory_mib = 8192 }}\n"
        ))
        .unwrap();
        let jobs = config.jobs.unwrap();
        assert_eq!(jobs.running, 4);
        assert_eq!(jobs.limits.timeout_secs, Some(7200));
        assert_eq!(jobs.limits.memory_mib, Some(8192));
    }

    #[test]
    fn running_is_bounded() {
        for running in [0, MAX_JOBS_RUNNING + 1] {
            let error = parse(&format!("{SANDBOX}[jobs]\nrunning = {running}\n")).unwrap_err();
            assert!(error.to_string().contains("running is"), "{error}");
        }
        assert!(parse(&format!("{SANDBOX}[jobs]\nrunning = {MAX_JOBS_RUNNING}\n")).is_ok());
    }

    #[test]
    fn no_jobs_section_means_no_jobs() {
        assert_eq!(parse(SANDBOX).unwrap().jobs, None);
    }
}
