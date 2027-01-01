//! The deny-by-default profile for each macOS command.

use std::path::{Path, PathBuf};

use autumn_harvest::sandbox::NetworkPolicy;
use tokio::process::Command;

#[cfg(target_os = "macos")]
const BASE: &str = r#"
(version 1)
(deny default)
(import "/System/Library/Sandbox/Profiles/dyld-support.sb")
(allow process-exec process-fork)
(allow signal process-info* (target same-sandbox))
(allow file-read-metadata)
(allow sysctl-read
    (sysctl-name "hw.pagesize" "hw.pagesize_compat" "hw.logicalcpu" "hw.activecpu"
                 "hw.ncpu" "kern.osrelease" "kern.osversion" "kern.osvariant_status"))
; uname(3) reads these and kern.osrelease. Node aborts at its start without them.
(allow sysctl-read
    (sysctl-name "hw.machine" "kern.hostname" "kern.ostype" "kern.version"))
(allow file-read*
    (subpath "/System/Library") (subpath "/bin") (subpath "/sbin")
    (subpath "/usr/bin") (subpath "/usr/lib") (subpath "/usr/libexec")
    (subpath "/usr/share") (subpath "/usr/sbin") (subpath "/dev/fd") (literal "/dev/null")
    (literal "/dev/urandom") (literal "/dev/random") (literal "/private/var/select/sh"))
(allow file-write-data
    (require-all (literal "/dev/null") (vnode-type CHARACTER-DEVICE)))
(allow file-read* file-write*
    (subpath (param "LG_WORK")) (subpath (param "LG_SCRATCH")))
(deny file-write-unlink (literal (param "LG_WORK")) (literal (param "LG_SCRATCH")))
(deny file-link)
(deny system-fcntl (fcntl-command 80 110))
"#;

const NETWORK: &str = r#"
(allow system-socket (socket-domain AF_INET AF_INET6 AF_UNIX))
(allow network-outbound (remote ip "*:*"))
(allow network-bind network-inbound (local ip "localhost:*"))
(allow network-outbound (remote unix-socket (path-literal "/private/var/run/mDNSResponder")))
(allow mach-lookup (global-name "com.apple.TrustEvaluationAgent"))
(allow file-read*
    (literal "/private/etc/hosts") (literal "/private/var/run/resolv.conf")
    (literal "/private/etc/ssl/openssl.cnf") (literal "/private/etc/ssl/cert.pem"))
"#;

#[derive(Debug, Clone)]
pub(super) struct Policy {
    profile: String,
    read_only: Vec<PathBuf>,
    network: bool,
}

impl Policy {
    /// Builds the profile from resolved paths. The paths go to parameters,
    /// so characters in a path cannot become profile rules.
    #[cfg(target_os = "macos")]
    pub(super) fn new(read_only: Vec<PathBuf>, network: bool) -> Self {
        use std::fmt::Write as _;

        let mut profile = BASE.to_owned();
        for index in 0..read_only.len() {
            let _ = writeln!(
                profile,
                "(allow file-read* (subpath (param \"LG_READ_{index}\")))"
            );
        }
        Self {
            profile,
            read_only,
            network,
        }
    }

    /// Whether the policy can grant IP networking.
    pub(super) const fn network(&self) -> bool {
        self.network
    }

    /// Launches a command under Seatbelt. A failure exits this attempt.
    pub(super) fn command(
        &self,
        work: &Path,
        scratch: &Path,
        program: &str,
        network: NetworkPolicy,
    ) -> Command {
        use std::ffi::OsString;

        let parameter = |key: &str, value: &Path| {
            let mut pair = OsString::from(key);
            pair.push("=");
            pair.push(value);
            pair
        };
        let mut command = Command::new("/usr/bin/sandbox-exec");
        let mut profile = self.profile.clone();
        if self.network && network == NetworkPolicy::Allow {
            profile.push_str(NETWORK);
        }
        command.args(["-p", &profile]);
        command.arg("-D").arg(parameter("LG_WORK", work));
        command.arg("-D").arg(parameter("LG_SCRATCH", scratch));
        for (index, path) in self.read_only.iter().enumerate() {
            command
                .arg("-D")
                .arg(parameter(&format!("LG_READ_{index}"), path));
        }
        command.arg("--").arg(program);
        command
    }
}
