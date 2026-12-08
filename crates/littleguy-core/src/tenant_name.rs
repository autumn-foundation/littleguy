//! The name kernel of a durable tenant (ADR 0048, ADR `durability`): which
//! owner names may name a tenant.
//!
//! Durability keeps the files of a tenant as `<root>/<name>.db` and
//! `<root>/<name>.harvest.db`. So a name must stay one path component. It
//! must hold no `.`, or the database of one owner could be the runtime of
//! another.
//!
//! A name has 1 to [`MAX_TENANT_NAME`] bytes. Each byte is a lower-case
//! ASCII letter, a digit, `-` or `_`. The first byte is not `-` or `_`.
//! The autumn-web fleet has the same rule for a tenant id.
//!
//! `formal/verus/src/tenant_name.rs` proves that the kernel is exactly that
//! reading, and that the files of two tenants never meet. Each body between
//! the mirror markers matches the proof.

/// The longest tenant name, in bytes.
pub const MAX_TENANT_NAME: usize = 128;

/// The rule of a tenant name, as an error says it after the name.
pub const RULE: &str = "is not a tenant name: use 1 to 128 lowercase letters, digits, `-` and `_`, \
     and start with a letter or a digit";

/// Whether `b` may appear in a tenant name: `a`-`z`, `0`-`9`, `-` or `_`.
const fn is_tenant_byte(b: u8) -> bool {
    // mirror-begin is_tenant_byte
    (97 <= b && b <= 122) || (48 <= b && b <= 57) || b == 45 || b == 95
    // mirror-end is_tenant_byte
}

/// Whether each byte of `p` from `i` on may appear in a name. The
/// recursion is as deep as the name is long.
const fn all_tenant_bytes(p: &[u8], i: usize) -> bool {
    // mirror-begin all_tenant_bytes
    i >= p.len() || (is_tenant_byte(p[i]) && all_tenant_bytes(p, i + 1))
    // mirror-end all_tenant_bytes
}

/// [`is_tenant_name`] on the bytes of a name.
#[must_use]
pub const fn is_tenant_name_bytes(p: &[u8]) -> bool {
    // mirror-begin is_tenant_name_bytes
    !p.is_empty() && p.len() <= 128 && p[0] != 45 && p[0] != 95 && all_tenant_bytes(p, 0)
    // mirror-end is_tenant_name_bytes
}

/// Whether `name` may name a durable tenant.
#[must_use]
pub const fn is_tenant_name(name: &str) -> bool {
    is_tenant_name_bytes(name.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_bound_is_the_proved_bound() {
        assert_eq!(MAX_TENANT_NAME, 128);
        assert!(is_tenant_name(&"a".repeat(MAX_TENANT_NAME)));
        assert!(!is_tenant_name(&"a".repeat(MAX_TENANT_NAME + 1)));
    }

    #[test]
    fn plain_names_pass() {
        for name in ["mark", "ana", "a", "0", "team-1", "a_b", "x--y", "9lives"] {
            assert!(is_tenant_name(name), "{name} is a tenant name");
        }
    }

    #[test]
    fn a_name_that_leaves_the_folder_or_meets_another_file_is_refused() {
        for name in [
            "",
            "-a",
            "_a",
            ".",
            "..",
            "../x",
            "a/b",
            "a.harvest",
            "a.db",
            "Mark",
            "a b",
            "a\\b",
            "é",
            "a\n",
        ] {
            assert!(!is_tenant_name(name), "{name:?} is no tenant name");
        }
    }

    /// The tenant database of `name`.
    fn database(name: &str) -> String {
        format!("{name}.db")
    }

    /// The runtime file of `name`.
    fn runtime(name: &str) -> String {
        format!("{name}.harvest.db")
    }

    proptest! {
        #[test]
        fn a_tenant_name_is_one_plain_component(name in "[a-zA-Z0-9_./ -]{0,140}") {
            if is_tenant_name(&name) {
                prop_assert!(!name.contains('/'));
                prop_assert!(!name.contains('.'));
                prop_assert!(name.len() <= MAX_TENANT_NAME);
                prop_assert_ne!(database(&name), runtime(&name));
            }
        }

        #[test]
        fn two_names_never_share_a_file(a in "[a-z0-9][a-z0-9_.-]{0,12}", b in "[a-z0-9][a-z0-9_.-]{0,12}") {
            if is_tenant_name(&a) && is_tenant_name(&b) {
                prop_assert_ne!(database(&a), runtime(&b));
                if a != b {
                    prop_assert_ne!(database(&a), database(&b));
                }
            }
        }
    }
}
