use super::*;

#[test]
fn the_starting_text_passes_its_own_check() {
    let sections = littleguy_core::metaskill::parse(STARTING).unwrap();
    assert_eq!(sections.len(), 6);
}

#[test]
fn with_no_file_the_agent_uses_the_starting_text() {
    let dir = tempfile::tempdir().unwrap();
    let found = load(dir.path()).unwrap();
    assert!(found.shipped);
    assert_eq!(found.text, STARTING);
    assert_eq!(found.problems, Vec::<String>::new());
    assert_eq!(crate::skills::load(dir.path()).unwrap().skills.len(), 0);
}

#[test]
fn a_write_checks_the_text_and_keeps_the_last_version() {
    let dir = tempfile::tempdir().unwrap();
    let shipped = load(dir.path()).unwrap();
    let refused = write(dir.path(), "## Read the task\n\nOpen /etc/hosts.\n").unwrap();
    assert_ne!(refused, Vec::<String>::new());
    assert!(!path(dir.path()).exists(), "a refused text writes nothing");

    let edited = STARTING.replace("Make one repair only.", "Make one repair, no more.");
    assert_eq!(
        write(dir.path(), &edited.replace('\n', "\r\n")).unwrap(),
        Vec::<String>::new()
    );
    let first = load(dir.path()).unwrap();
    assert!(!first.shipped);
    assert_eq!(first.text, edited, "a form's line ends become Unix ones");
    assert_ne!(first.digest, shipped.digest);

    assert_eq!(write(dir.path(), STARTING).unwrap(), Vec::<String>::new());
    let retired = dir.path().join(DIR).join(crate::skills::RETIRED);
    let kept: Vec<String> = std::fs::read_dir(&retired)
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    assert_eq!(kept, vec![edited]);
    assert_eq!(load(dir.path()).unwrap().digest, shipped.digest);
    assert_eq!(crate::skills::load(dir.path()).unwrap().skills.len(), 0);
}

#[test]
fn a_hand_edit_that_the_check_refuses_shows_but_does_not_count() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(DIR)).unwrap();
    std::fs::write(path(dir.path()), "## Read the task\n\nRead it.\n").unwrap();
    let found = load(dir.path()).unwrap();
    assert!(!found.shipped);
    assert_eq!(found.text, "## Read the task\n\nRead it.\n");
    assert_ne!(found.problems, Vec::<String>::new());
    assert_eq!(found.digest, digest(STARTING));
    assert_eq!(found.in_use(), STARTING);
}

#[test]
fn a_file_that_passes_is_the_text_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let edited = STARTING.replace("Make one repair only.", "Make one repair, no more.");
    write(dir.path(), &edited).unwrap();
    assert_eq!(load(dir.path()).unwrap().in_use(), edited);
}

/// Issue #384: some Windows editors start a file with a byte order mark.
#[test]
fn a_byte_order_mark_goes_from_a_write_and_from_a_hand_edit() {
    let dir = tempfile::tempdir().unwrap();
    let marked = format!("\u{feff}{STARTING}");
    assert_eq!(write(dir.path(), &marked).unwrap(), Vec::<String>::new());
    assert_eq!(std::fs::read_to_string(path(dir.path())).unwrap(), STARTING);

    std::fs::write(path(dir.path()), &marked).unwrap();
    let found = load(dir.path()).unwrap();
    assert_eq!(found.problems, Vec::<String>::new());
    assert_eq!(found.in_use(), STARTING);
    assert_eq!(found.digest, digest(STARTING));
}
