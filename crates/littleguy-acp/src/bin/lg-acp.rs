//! `lg-acp`: the Agent Client Protocol bridge of littleguy for an agent on
//! a Sprite, through zerg (zerg ADR `an-editor-reaches-an-agent`).
//!
//! Zed starts it as a custom agent server:
//!
//! ```json
//! { "type": "custom", "command": "lg-acp",
//!   "args": ["--zerg", "https://zerg.example"],
//!   "env": { "LG_EDITOR_TOKEN": "zed.<agent>.<token>" } }
//! ```
//!
//! The Editor page of the agent in zerg gives this entry, with its token.

use std::io::Write as _;
use std::process::ExitCode;
use std::sync::Arc;

use littleguy_acp::zerg::{self, Zerg};

/// The help of the binary.
const USAGE: &str = "usage: lg-acp --zerg <url>

Speaks the Agent Client Protocol on stdin and stdout, for an editor such
as Zed, and reaches the agent of LG_EDITOR_TOKEN through zerg at <url>.
The Editor page of the agent in zerg gives the token and the whole Zed
settings entry.";

/// The zerg URL in `args`, or the text to print and the exit code.
fn zerg_url(args: &[String]) -> Result<String, (String, u8)> {
    match args {
        [flag] if flag == "--help" || flag == "-h" => Err((USAGE.to_owned(), 0)),
        [flag] if flag == "--version" || flag == "-V" => {
            Err((format!("lg-acp {}", env!("CARGO_PKG_VERSION")), 0))
        }
        [flag, url] if flag == "--zerg" => Ok(url.clone()),
        [one] => one
            .strip_prefix("--zerg=")
            .map(str::to_owned)
            .ok_or_else(|| (USAGE.to_owned(), 2)),
        _ => Err((USAGE.to_owned(), 2)),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let url = match zerg_url(&args) {
        Ok(url) => url,
        Err((text, 0)) => {
            // A reader that is gone, as in `lg-acp --help | head -1`, needs
            // no text and no panic.
            let _ = writeln!(std::io::stdout(), "{text}");
            return ExitCode::SUCCESS;
        }
        Err((text, code)) => {
            eprintln!("{text}");
            return ExitCode::from(code);
        }
    };
    // Another crate of this process may have set the provider already.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let zerg = match Zerg::new(&url, std::env::var(zerg::TOKEN_ENV).ok()) {
        Ok(zerg) => zerg,
        Err(error) => {
            eprintln!("lg-acp: {error}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("lg-acp: the runtime did not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let bridge = littleguy_acp::Bridge::new(zerg);
    let served = runtime.block_on(littleguy_acp::rpc::serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        Arc::new(bridge),
    ));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lg-acp: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::zerg_url;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn the_url_comes_from_the_zerg_flag() {
        assert_eq!(
            zerg_url(&args(&["--zerg", "https://z"])),
            Ok(String::from("https://z"))
        );
        assert_eq!(
            zerg_url(&args(&["--zerg=https://z"])),
            Ok(String::from("https://z"))
        );
        assert_eq!(zerg_url(&args(&["--help"])).unwrap_err().1, 0);
        assert_eq!(zerg_url(&args(&["-V"])).unwrap_err().1, 0);
        for wrong in [
            &[][..],
            &["https://z"],
            &["--zerg"],
            &["--url", "https://z"],
        ] {
            assert_eq!(zerg_url(&args(wrong)).unwrap_err().1, 2, "{wrong:?}");
        }
    }
}
