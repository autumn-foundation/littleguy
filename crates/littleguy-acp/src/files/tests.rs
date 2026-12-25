use std::path::Path;

use super::*;

#[test]
fn a_relative_path_joins_one_segment_at_a_time() {
    assert_eq!(
        join(Path::new("/w"), "src/main.rs"),
        Path::new("/w").join("src").join("main.rs")
    );
}

#[test]
fn a_new_file_counts_by_its_nearest_folder() {
    let dir = tempfile::tempdir().unwrap();
    assert!(inside(dir.path(), &dir.path().join("a").join("b.rs")));
    assert!(inside(dir.path(), dir.path()));
    let other = tempfile::tempdir().unwrap();
    assert!(!inside(dir.path(), &other.path().join("x")));
    assert!(!inside(&dir.path().join("missing"), &dir.path().join("x")));
}

#[test]
fn each_mode_reads_back_from_its_id() {
    for mode in [Mode::Ask, Mode::Edit] {
        assert_eq!(Mode::of(mode.id()), Some(mode));
    }
    assert_eq!(Mode::of("plan"), None);
}

#[test]
fn a_command_shows_as_one_short_line() {
    assert_eq!(title("ls", &[]), "Run `ls`");
    assert_eq!(
        title("cargo", &[String::from("test"), String::from("-q")]),
        "Run `cargo test -q`"
    );
    let long = title("echo", &["x".repeat(500)]);
    assert!(long.ends_with("…`"), "{long}");
    assert!(long.chars().count() < 220);
}

/// A link to a file that does not exist does not resolve, but a write
/// follows it. So it counts as outside, also when the link sits inside.
#[cfg(unix)]
#[cfg(unix)]
#[test]
fn a_dangling_link_counts_as_outside() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let link = dir.path().join("out.rs");
    std::os::unix::fs::symlink(other.path().join("absent.rs"), &link).unwrap();
    assert!(!inside(dir.path(), &link));
    let inner = dir.path().join("inner.rs");
    std::os::unix::fs::symlink(dir.path().join("absent.rs"), &inner).unwrap();
    assert!(!inside(dir.path(), &inner), "it may point anywhere later");
}

/// A file and a link to it are one file, also a new file in a linked
/// folder.
#[cfg(unix)]
#[cfg(unix)]
#[test]
fn a_link_and_its_file_are_one_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "a").unwrap();
    std::os::unix::fs::symlink(dir.path().join("a.rs"), dir.path().join("b.rs")).unwrap();
    assert_eq!(
        identity(&dir.path().join("a.rs")),
        identity(&dir.path().join("b.rs"))
    );
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("src"), dir.path().join("lib")).unwrap();
    assert_eq!(
        identity(&dir.path().join("src").join("new.rs")),
        identity(&dir.path().join("lib").join("new.rs"))
    );
    assert_ne!(
        identity(&dir.path().join("a.rs")),
        identity(&dir.path().join("c.rs"))
    );
}
