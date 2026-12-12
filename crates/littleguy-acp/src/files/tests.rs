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
