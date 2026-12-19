//! The post-quantum TLS provider of littleguy (issue #158).
//!
//! A quantum adversary can record TLS traffic today and decrypt it later.
//! A hybrid key exchange closes that gap. `X25519MLKEM768` joins X25519
//! with ML-KEM-768. The session stays secure while either part holds.
//!
//! Every outbound client of littleguy reads the rustls process default
//! provider: the model providers, the chat channels and the web tools.
//! [`install_default`] installs this provider as that default. It offers
//! `X25519MLKEM768` first. A server without ML-KEM still connects over a
//! classical group.
//!
//! The provider is `aws-lc-rs`, as in autumn-harvest (issue #2865 there).
//! Its ML-KEM is audited and FIPS-validated. The two repositories so
//! install the same provider, with the same group order.

use std::fmt::Display;
use std::sync::{Arc, Once};

use rustls::NamedGroup;
use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs};

/// The key exchange groups, in the order of preference.
///
/// The hybrid group comes first. `MLKEM1024` serves a server that follows
/// CNSA 2.0 and offers ML-KEM alone. The classical groups come last, so an
/// older server still connects.
pub const KX_GROUPS: &[&dyn SupportedKxGroup] = &[
    aws_lc_rs::kx_group::X25519MLKEM768,
    aws_lc_rs::kx_group::MLKEM1024,
    aws_lc_rs::kx_group::X25519,
    aws_lc_rs::kx_group::SECP256R1,
    aws_lc_rs::kx_group::SECP384R1,
];

/// The groups that resist a quantum adversary.
const POST_QUANTUM_GROUPS: &[NamedGroup] = &[NamedGroup::X25519MLKEM768, NamedGroup::MLKEM1024];

/// The `aws-lc-rs` provider with [`KX_GROUPS`].
#[must_use]
pub fn crypto_provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: KX_GROUPS.to_vec(),
        ..aws_lc_rs::default_provider()
    }
}

/// Install [`crypto_provider`] as the process default, once.
///
/// Reqwest panics without a process provider. The first install of a
/// process wins, and a later one does nothing. So `lg` calls this first in
/// `main`, and each client calls it again before it builds.
///
/// Returns whether the process default prefers a post-quantum group. It
/// is `false` when some other code installed its own provider first. A
/// warning then names the risk.
pub fn install_default() -> bool {
    // An `Err` means that a provider is installed already.
    let _ = crypto_provider().install_default();
    let prefers = default_prefers_post_quantum();
    if !prefers {
        tracing::warn!(
            "the process TLS provider does not prefer a post-quantum key exchange, so \
             recorded TLS traffic is open to later decryption (issue #158)"
        );
    }
    prefers
}

/// Whether the process default provider prefers a post-quantum group.
///
/// It is `false` when no provider is installed.
#[must_use]
pub fn default_prefers_post_quantum() -> bool {
    CryptoProvider::get_default().is_some_and(prefers_post_quantum)
}

/// Whether the first group of `provider` resists a quantum adversary.
#[must_use]
pub fn prefers_post_quantum(provider: &Arc<CryptoProvider>) -> bool {
    provider
        .kx_groups
        .first()
        .is_some_and(|group| POST_QUANTUM_GROUPS.contains(&group.name()))
}

/// A client TLS config on the Mozilla roots that `webpki-roots` bundles,
/// with [`crypto_provider`].
///
/// A machine with no CA bundle, such as a task image without
/// `ca-certificates`, gives the platform verifier no roots (issue #378).
/// Each client then falls back to this config.
///
/// # Errors
///
/// Returns the error of rustls when the provider offers no safe protocol
/// version.
pub fn bundled_roots() -> Result<rustls::ClientConfig, rustls::Error> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    Ok(
        rustls::ClientConfig::builder_with_provider(Arc::new(crypto_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// Builds a client on the roots of the system, or on [`bundled_roots`]
/// when that build fails.
///
/// `build` gets `None` for the roots of the system, and the bundled config
/// for the second try. The first fallback of a process logs one warning.
///
/// # Errors
///
/// Returns both errors when neither build works.
pub fn with_roots<T, E: Display>(
    build: impl Fn(Option<rustls::ClientConfig>) -> Result<T, E>,
) -> Result<T, String> {
    static WARNED: Once = Once::new();
    let system = match build(None) {
        Ok(client) => return Ok(client),
        Err(error) => error.to_string(),
    };
    WARNED.call_once(|| {
        tracing::warn!(
            error = %system,
            "the system gave no CA roots, so TLS uses the Mozilla roots built into lg; \
             install ca-certificates to use the roots of the system"
        );
    });
    let bundled = bundled_roots().map_err(|error| format!("{system}; bundled roots: {error}"))?;
    build(Some(bundled)).map_err(|error| format!("{system}; bundled roots: {error}"))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs};
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
    use rustls::{ClientConnection, NamedGroup, RootCertStore, ServerConnection};

    use super::{
        KX_GROUPS, bundled_roots, crypto_provider, install_default, prefers_post_quantum,
        with_roots,
    };

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// Run one in-memory handshake against a server that offers only
    /// `groups`, and return the negotiated group.
    fn negotiate(groups: &[&'static dyn SupportedKxGroup]) -> Fallible<NamedGroup> {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
        let der = cert.cert.der().clone();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
        let server_provider = CryptoProvider {
            kx_groups: groups.to_vec(),
            ..aws_lc_rs::default_provider()
        };
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(server_provider))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], key)?;
        let mut roots = RootCertStore::empty();
        roots.add(der)?;
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(crypto_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut server = ServerConnection::new(Arc::new(server))?;
        let mut client =
            ClientConnection::new(Arc::new(client), ServerName::try_from("localhost")?)?;
        let mut buf = Vec::new();
        for _ in 0..16 {
            if !client.is_handshaking() && !server.is_handshaking() {
                break;
            }
            buf.clear();
            while client.wants_write() {
                client.write_tls(&mut buf)?;
            }
            let mut read = buf.as_slice();
            while !read.is_empty() {
                server.read_tls(&mut read)?;
            }
            server.process_new_packets()?;
            buf.clear();
            while server.wants_write() {
                server.write_tls(&mut buf)?;
            }
            let mut read = buf.as_slice();
            while !read.is_empty() {
                client.read_tls(&mut read)?;
            }
            client.process_new_packets()?;
        }
        if client.is_handshaking() {
            return Err("the handshake did not finish".into());
        }
        client
            .negotiated_key_exchange_group()
            .map(SupportedKxGroup::name)
            .ok_or_else(|| "no group was negotiated".into())
    }

    #[test]
    fn a_hybrid_only_server_negotiates_the_hybrid_group() -> Fallible<()> {
        let group = negotiate(&[aws_lc_rs::kx_group::X25519MLKEM768])?;
        assert_eq!(group, NamedGroup::X25519MLKEM768);
        Ok(())
    }

    #[test]
    fn a_server_with_every_group_picks_the_hybrid_group() -> Fallible<()> {
        assert_eq!(negotiate(KX_GROUPS)?, NamedGroup::X25519MLKEM768);
        Ok(())
    }

    #[test]
    fn a_cnsa_mlkem1024_only_server_connects() -> Fallible<()> {
        assert_eq!(
            negotiate(&[aws_lc_rs::kx_group::MLKEM1024])?,
            NamedGroup::MLKEM1024
        );
        Ok(())
    }

    #[test]
    fn a_classical_only_server_still_connects() -> Fallible<()> {
        let group = negotiate(&[aws_lc_rs::kx_group::SECP384R1])?;
        assert_eq!(group, NamedGroup::secp384r1);
        Ok(())
    }

    #[test]
    fn the_installed_default_prefers_a_post_quantum_group() {
        assert!(install_default());
        assert!(install_default(), "a second install keeps the first one");
        let classical = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let classical = Arc::new(CryptoProvider {
            kx_groups: vec![aws_lc_rs::kx_group::X25519],
            ..Arc::unwrap_or_clone(classical)
        });
        assert!(!prefers_post_quantum(&classical));
    }

    /// The workspace root, two levels above this crate.
    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }

    /// Each Rust source of the workspace, except this file.
    fn rust_sources(root: &Path) -> Vec<PathBuf> {
        let mut pending = vec![root.join("crates"), root.join("xtask")];
        let mut sources = Vec::new();
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name != "target") {
                        pending.push(path);
                    }
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && !path.ends_with("littleguy-core/src/tls.rs")
                {
                    sources.push(path);
                }
            }
        }
        sources
    }

    /// A client on the classical `ring` provider would undo this module.
    /// Each client calls [`install_default`] instead.
    #[test]
    fn no_workspace_source_selects_the_classical_ring_provider() -> Fallible<()> {
        let needle = ["crypto::ring::", "default_provider"].concat();
        let mut offenders = Vec::new();
        for path in rust_sources(&workspace_root()) {
            if std::fs::read_to_string(&path)?.contains(&needle) {
                offenders.push(path);
            }
        }
        assert!(
            offenders.is_empty(),
            "classical ring provider in {offenders:?}"
        );
        Ok(())
    }

    #[test]
    fn a_client_that_builds_on_the_system_roots_takes_no_bundle() -> Fallible<()> {
        let built =
            with_roots(|tls| tls.map_or(Ok("system"), |_| Err("the bundle was tried".to_owned())))?;
        assert_eq!(built, "system");
        Ok(())
    }

    #[test]
    fn a_machine_with_no_roots_falls_back_to_the_bundle() -> Fallible<()> {
        let built = with_roots(|tls| tls.ok_or("No CA certificates were loaded from the system"))?;
        assert!(prefers_post_quantum(built.crypto_provider()));
        Ok(())
    }

    #[test]
    fn both_errors_come_back_when_neither_build_works() {
        let Err(error) = with_roots(|tls| -> Result<(), String> {
            Err(if tls.is_some() { "second" } else { "first" }.to_owned())
        }) else {
            panic!("a failed build gave a client");
        };
        assert!(error.contains("first"), "{error}");
        assert!(error.contains("bundled roots: second"), "{error}");
    }

    #[test]
    fn the_bundle_holds_the_mozilla_roots() -> Fallible<()> {
        let config = bundled_roots()?;
        assert!(prefers_post_quantum(config.crypto_provider()));
        assert!(webpki_roots::TLS_SERVER_ROOTS.len() > 100);
        Ok(())
    }
}
