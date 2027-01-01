//! Which `[sandbox]` runs code in a checkout.

use littleguy_core::Config;

use super::Checkouts;
use crate::sandbox::ToolchainWatch;

fn of(text: &str) -> Result<Checkouts, &'static str> {
    let config = Config::parse(&format!("owner = \"mark\"\n[sandbox]\n{text}")).unwrap();
    Checkouts::new(
        config.sandbox.as_ref().unwrap(),
        Vec::new(),
        &ToolchainWatch::default(),
    )
}

#[test]
fn a_backend_that_shares_no_folder_is_refused() {
    let firecracker = "backend = \"firecracker\"\n[sandbox.firecracker]\nfirecracker = \"/a\"\n\
                       jailer = \"/b\"\nkernel = \"/c\"\nrootfs = \"/d\"\nuid = 1000\ngid = 1000\n";
    assert!(of(firecracker).unwrap_err().contains("no folder"));
    assert!(of("backend = \"host\"\nnetwork = true\n").is_ok());
    assert!(of("backend = \"seatbelt\"\nwork_dir = \"/work\"\n").is_ok());
}

// The engine runs the code of a root `lg` as `nobody`.
#[cfg(target_os = "linux")]
#[test]
fn the_process_backend_needs_a_plain_user() {
    let root = rustix::process::geteuid().is_root();
    assert_eq!(of("backend = \"process\"\n").is_err(), root);
}

#[test]
fn a_run_gets_the_maximum_of_each_limit_that_it_leaves_out() {
    let checkouts =
        of("backend = \"host\"\nnetwork = true\n[sandbox.limits.max]\nmemory_mib = 9000\n")
            .unwrap();
    let policy = checkouts.policy();
    assert_eq!(policy.default_limits, policy.max_limits);
    assert_eq!(policy.max_limits.memory_bytes, 9_000 << 20);
}
