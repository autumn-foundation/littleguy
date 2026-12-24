//! What a command prints on standard output.
//!
//! `println!` panics when the reader of a pipe is gone, as in
//! `lg chat | head` (issue 344). These functions return [`ReaderGone`]
//! instead, and `main` ends the process with no text. So a command that
//! asks a question stops before it reads an answer: nobody saw the
//! question.

use std::io::{ErrorKind, Write};

/// The exit status when the reader is gone: 128 and the number of
/// SIGPIPE, as a shell reports a program that the signal stops.
pub const READER_GONE: u8 = 141;

/// The reader of standard output is gone.
#[derive(Debug)]
pub struct ReaderGone;

impl std::fmt::Display for ReaderGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the reader of the output is gone")
    }
}

impl std::error::Error for ReaderGone {}

/// Prints `text` and a line feed.
///
/// # Errors
///
/// Returns [`ReaderGone`] when the pipe has no reader, or the error of a
/// write that fails, as on a full disk.
pub fn line(text: &str) -> anyhow::Result<()> {
    write(&mut std::io::stdout().lock(), &format!("{text}\n"))
}

/// Prints `text` as it is, such as a question with its answer on the same
/// line.
///
/// # Errors
///
/// Returns an error as [`line`] does.
pub fn raw(text: &str) -> anyhow::Result<()> {
    write(&mut std::io::stdout().lock(), text)
}

fn write(out: &mut impl Write, text: &str) -> anyhow::Result<()> {
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|error| {
            if error.kind() == ErrorKind::BrokenPipe {
                ReaderGone.into()
            } else {
                anyhow::Error::from(error).context("writing the output")
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A writer that fails with one kind of error.
    struct Fails(ErrorKind);

    impl Write for Fails {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn only_a_reader_that_goes_is_quiet() {
        let gone = write(&mut Fails(ErrorKind::BrokenPipe), "text").unwrap_err();
        assert!(gone.is::<ReaderGone>());
        let full = write(&mut Fails(ErrorKind::StorageFull), "text").unwrap_err();
        assert!(!full.is::<ReaderGone>());
        let mut out = Vec::new();
        write(&mut out, "text").unwrap();
        assert_eq!(out, b"text");
    }
}
