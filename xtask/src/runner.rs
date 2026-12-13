//! Preparation of a CI runner host.
//!
//! A step of this kind runs with `sudo` and changes the host, so each one
//! refuses to run outside CI. A developer machine keeps its own settings.

use smop::prelude::*;

/// The sysctl that lets an unprivileged process make a user namespace.
/// Ubuntu 24.04 turns the restriction on through `AppArmor`.
pub const ALLOW_USERNS: &str = "kernel.apparmor_restrict_unprivileged_userns=0";

/// Lets an unprivileged process make a user namespace.
///
/// The sandbox mounts the private files of a tool in a user namespace
/// (ADR 0064). The hosted Ubuntu runner refuses it by default, so the
/// test, feature and coverage jobs run this step before their tests.
pub fn allow_userns() -> Result<()> {
    ensure!(
        env::is_ci(),
        "`runner allow-userns` changes a kernel setting with sudo; it runs only in CI"
    );
    sh::cmd("sudo")
        .args(["sysctl", "-w", ALLOW_USERNS])
        .echo()
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sysctl_clears_the_restriction() {
        let (key, value) = ALLOW_USERNS.split_once('=').unwrap();
        assert_eq!(key, "kernel.apparmor_restrict_unprivileged_userns");
        assert_eq!(value, "0");
    }
}
