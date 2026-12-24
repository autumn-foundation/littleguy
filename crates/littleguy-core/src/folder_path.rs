//! The folders that the config names (ADR `folders-the-config-names`).
//!
//! `[skills] dir`, `[scripts] dir` and `[projects] dir` name folders. `~`
//! alone is the home folder, and `~/rest` is in it. An absolute path stays
//! as it is. A relative path starts at the folder of the config file.
//! `[san_mateo] catalog` names a file, and takes the same rule.
//!
//! [`folder_shape`] reads the shape from the bytes of the path.
//! `formal/verus/src/folder_path.rs` proves that each path has exactly one
//! shape, and that a relative path never starts with `~` or `/`. Each body
//! between the mirror markers matches the proof.

use std::path::{Path, PathBuf};

use thiserror::Error;

/// The shape of a folder path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderShape {
    /// No bytes.
    Empty,
    /// `~` or `~/rest`: the home folder of the owner.
    Home,
    /// `~user...`: the home folder of another user.
    OtherHome,
    /// Starts with `/`.
    Absolute,
    /// Any other path.
    Relative,
}

/// The shape of the path with the bytes `p`.
#[must_use]
pub const fn folder_shape(p: &[u8]) -> FolderShape {
    // mirror-begin folder_shape
    if p.is_empty() {
        return FolderShape::Empty;
    }
    if p[0] == 126 {
        if p.len() == 1 || p[1] == 47 {
            return FolderShape::Home;
        }
        return FolderShape::OtherHome;
    }
    if p[0] == 47 {
        FolderShape::Absolute
    } else {
        FolderShape::Relative
    }
    // mirror-end folder_shape
}

/// Why a folder path is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FolderError {
    /// The path is empty.
    #[error("is empty")]
    Empty,
    /// The path starts with `~user`.
    #[error("names the home folder of another user: only `~` and `~/` expand")]
    OtherHome,
    /// The path starts with `~`, and `HOME` is not set.
    #[error("starts with `~`, but HOME is not set")]
    NoHome,
}

/// Returns the full path of the folder `named`. `~` becomes `home`. A
/// relative path starts at `base`. With no `base`, it stays relative.
///
/// # Errors
///
/// Returns an error when `named` is empty, names the home of another user,
/// or starts with `~` and `home` is `None`.
pub fn expand(
    named: &Path,
    base: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, FolderError> {
    match folder_shape(named.as_os_str().as_encoded_bytes()) {
        FolderShape::Empty => Err(FolderError::Empty),
        FolderShape::OtherHome => Err(FolderError::OtherHome),
        FolderShape::Home => {
            let home = home.ok_or(FolderError::NoHome)?;
            // The first component is `~`. The rest has no root, so the join
            // starts at the home folder.
            let mut parts = named.components();
            parts.next();
            let rest = parts.as_path();
            Ok(if rest.as_os_str().is_empty() {
                home.to_path_buf()
            } else {
                home.join(rest)
            })
        }
        FolderShape::Absolute => Ok(named.to_path_buf()),
        FolderShape::Relative => {
            Ok(base.map_or_else(|| named.to_path_buf(), |base| base.join(named)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn shape(text: &str) -> FolderShape {
        folder_shape(text.as_bytes())
    }

    #[test]
    fn each_shape_reads_from_the_first_bytes() {
        assert_eq!(shape(""), FolderShape::Empty);
        assert_eq!(shape("~"), FolderShape::Home);
        assert_eq!(shape("~/"), FolderShape::Home);
        assert_eq!(shape("~/notes/skills"), FolderShape::Home);
        assert_eq!(shape("~bob/notes"), FolderShape::OtherHome);
        assert_eq!(shape("~~"), FolderShape::OtherHome);
        assert_eq!(shape("/srv/skills"), FolderShape::Absolute);
        assert_eq!(shape("skills"), FolderShape::Relative);
        assert_eq!(shape("./skills"), FolderShape::Relative);
        assert_eq!(shape("notes/~/skills"), FolderShape::Relative);
    }

    #[test]
    fn a_tilde_goes_to_the_home_folder() {
        let home = Path::new("/home/qa");
        let base = Path::new("/etc/lg");
        let expanded = |text: &str| expand(Path::new(text), Some(base), Some(home));
        assert_eq!(expanded("~"), Ok(PathBuf::from("/home/qa")));
        assert_eq!(expanded("~/"), Ok(PathBuf::from("/home/qa")));
        assert_eq!(
            expanded("~/notes/skills"),
            Ok(PathBuf::from("/home/qa/notes/skills"))
        );
        assert_eq!(
            expanded("~//notes"),
            Ok(PathBuf::from("/home/qa/notes")),
            "a doubled slash adds no root"
        );
    }

    #[test]
    fn a_relative_path_starts_at_the_config_folder() {
        let base = Path::new("/etc/lg");
        assert_eq!(
            expand(Path::new("skills"), Some(base), None),
            Ok(PathBuf::from("/etc/lg/skills"))
        );
        assert_eq!(
            expand(Path::new("skills"), None, None),
            Ok(PathBuf::from("skills")),
            "with no config folder, it stays at the working folder"
        );
    }

    #[test]
    fn an_absolute_path_stays() {
        assert_eq!(
            expand(
                Path::new("/srv/s"),
                Some(Path::new("/etc/lg")),
                Some(Path::new("/h"))
            ),
            Ok(PathBuf::from("/srv/s"))
        );
    }

    #[test]
    fn a_path_that_cannot_place_fails() {
        let base = Some(Path::new("/etc/lg"));
        let home = Some(Path::new("/home/qa"));
        assert_eq!(expand(Path::new(""), base, home), Err(FolderError::Empty));
        assert_eq!(
            expand(Path::new("~bob/x"), base, home),
            Err(FolderError::OtherHome)
        );
        assert_eq!(
            expand(Path::new("~/x"), base, None),
            Err(FolderError::NoHome)
        );
        assert_eq!(expand(Path::new("~"), base, None), Err(FolderError::NoHome));
    }

    proptest! {
        /// Each shape gives its own result: `~` under the home, a relative
        /// path under the base, an absolute path as it is, and an error
        /// for an empty path or `~user`.
        #[test]
        fn each_shape_expands_to_its_own_folder(text in "[~/a-z.]{0,12}") {
            let (base, home) = (Path::new("/b"), Path::new("/h"));
            let named = Path::new(&text);
            let expanded = expand(named, Some(base), Some(home));
            match folder_shape(text.as_bytes()) {
                FolderShape::Empty => prop_assert_eq!(expanded, Err(FolderError::Empty)),
                FolderShape::OtherHome => prop_assert_eq!(expanded, Err(FolderError::OtherHome)),
                FolderShape::Home => {
                    let rest = named.strip_prefix("~").map_err(|e| TestCaseError::fail(e.to_string()))?;
                    prop_assert_eq!(expanded, Ok(home.join(rest)));
                }
                FolderShape::Relative => prop_assert_eq!(expanded, Ok(base.join(named))),
                FolderShape::Absolute => prop_assert_eq!(expanded, Ok(named.to_path_buf())),
            }
        }

        /// The kernel gives exactly one shape, and it matches the plain
        /// reading of the first two bytes. Most bytes are `~` or `/`, so
        /// each shape comes up often.
        #[test]
        fn the_shape_matches_the_plain_reading(
            p in proptest::collection::vec(
                prop_oneof![Just(b'~'), Just(b'/'), any::<u8>()],
                0..6,
            )
        ) {
            let want = match p.as_slice() {
                [] => FolderShape::Empty,
                [b'~'] | [b'~', b'/', ..] => FolderShape::Home,
                [b'~', ..] => FolderShape::OtherHome,
                [b'/', ..] => FolderShape::Absolute,
                _ => FolderShape::Relative,
            };
            prop_assert_eq!(folder_shape(&p), want);
        }
    }
}
