use proptest::prelude::*;

use super::*;

fn guide(body: impl Fn(&str) -> String) -> String {
    std::iter::once(String::from("# Metaskill\n"))
        .chain(
            SECTIONS
                .iter()
                .map(|heading| format!("\n## {heading}\n\n{}\n", body(heading))),
        )
        .collect()
}

#[test]
fn a_guide_of_the_six_sections_reads_back() {
    let text = guide(|heading| format!("Do the part named {heading}, and/or ask."));
    let sections = parse(&text).unwrap();
    assert_eq!(sections.len(), 6);
    assert_eq!(sections[5].heading, "Repair once");
    assert_eq!(
        sections[5].body,
        "Do the part named Repair once, and/or ask."
    );
    assert_eq!(parse(&render(&sections)).unwrap(), sections);
}

#[test]
fn a_path_or_a_file_name_is_refused_with_its_line() {
    let sheet = guide(|_| String::from("Open the sheet sales.xlsx first."));
    assert!(parse(&sheet).unwrap_err()[0].contains("(\"sales.xlsx\")"));
    for named in [
        "Open /etc/hosts first.",
        "Write to ~/notes.",
        "Look in ../data for it.",
        "Read src/lib/main first.",
        "Put it in out/report.csv.",
        "The sheet sales.xlsx has it.",
        r"Save it to C:\work.",
    ] {
        let text = guide(|heading| {
            if heading == "Check the result" {
                named.to_owned()
            } else {
                String::from("Read the task twice.")
            }
        });
        let problems = parse(&text).unwrap_err();
        assert_eq!(problems.len(), 1, "{named}: {problems:?}");
        assert!(
            problems[0].starts_with("line 17 names a path"),
            "{problems:?}"
        );
    }
}

#[test]
fn a_path_with_wide_characters_is_named_whole() {
    assert_eq!(names_a_path("Read src/lib/é first."), Some("src/lib/é"));
    assert_eq!(names_a_path("Read\u{3000}src/lib/é"), Some("src/lib/é"));
    assert_eq!(names_a_path("Open ~/notes\u{3000}now"), Some("~/notes"));
    let wide = guide(|_| String::from("Lire src/menu/été\u{2003}ici."));
    assert!(parse(&wide).unwrap_err()[0].contains("(\"src/menu/été\")"));
}

proptest! {
    /// Any line reads without a panic, and a named path is a part of it.
    #[test]
    fn any_line_reads_without_a_panic(line in "\\PC{0,80}") {
        if let Some(named) = names_a_path(&line) {
            prop_assert!(line.contains(named));
        }
    }
}

#[test]
fn plain_guide_words_are_not_paths() {
    for plain in [
        "Weigh speed and/or cost, e.g. the time it takes.",
        "Use 1/2 of the budget, then check.",
        "Read the input/output of each step.",
        // Issue #384: words that a slash joins, and product names.
        "Pick the read/write/run tool for each step.",
        "Say if it may (read/write/run/ask).",
        "Do a build/test/deploy pass, then YYYY/MM/DD.",
        "Lire/écrire/été.",
        "Know if the code runs on Node.js or Vue.js.",
        "A Node.js-based tool, **Next.js** or \"Three.js\", is fine.",
    ] {
        assert_eq!(names_a_path(plain), None, "{plain}");
        assert!(parse(&guide(|_| plain.to_owned())).is_ok(), "{plain}");
    }
}

/// Issue #384: the words rule lets no real path through.
#[test]
fn a_path_that_looks_like_words_is_still_named() {
    for (line, named) in [
        ("Read src/lib/main first.", "src/lib/main"),
        ("Read Docs/plans/next first.", "Docs/plans/next"),
        ("Read $BASE/plans/next.", "$BASE/plans/next."),
        ("Read plans/next/week/ first.", "plans/next/week/"),
        ("Read plans/next/week2 first.", "plans/next/week2"),
        ("Read plans/next/week.md first.", "plans/next/week.md"),
        ("Read my_plans/next/week.", "my_plans/next/week."),
        ("Use https://host/a/b now.", "https://host/a/b"),
        ("Open node.js first.", "node.js"),
        ("Open app/Node.js first.", "app/Node.js"),
        ("Open Node.js.map first.", "Node.js.map"),
        ("Open Index.js first.", "Index.js"),
        // A word before the path does not hide it.
        ("With read/write/run, open notes.md.", "notes.md."),
        ("On Node.js, open index.js.", "index.js."),
    ] {
        assert_eq!(names_a_path(line), Some(named), "{line}");
    }
}

/// Issue #384: some Windows editors start a file with a byte order mark.
#[test]
fn a_byte_order_mark_does_not_hide_the_title() {
    let text = guide(|_| String::from("Text."));
    let marked = format!("\u{feff}{text}");
    assert_eq!(parse(&marked), parse(&text));
    assert_eq!(without_mark(&marked), text);
    assert_eq!(without_mark(&text), text);
}

#[test]
fn only_the_title_line_is_cut() {
    assert_eq!(
        untitled("\n# My guide\n\n## Read the task\n"),
        "## Read the task"
    );
    assert_eq!(untitled("# Metaskill"), "");
    assert_eq!(
        untitled("## Read the task\n\n# Deep\n"),
        "## Read the task\n\n# Deep"
    );
}

#[test]
fn a_missing_a_moved_or_an_extra_section_is_refused() {
    let five = guide(|_| String::from("Text.")).replace("## Repair once", "## Retry");
    let problems = parse(&five).unwrap_err();
    assert!(
        problems[0].contains("They are: Read the task"),
        "{problems:?}"
    );
    assert!(parse("").unwrap_err()[0].ends_with("They are: none"));
    let early = format!("Intro line.\n{}", guide(|_| String::from("Text.")));
    let early_title =
        |number| format!("line {number} comes before the first section: only a `# ` title may");
    assert_eq!(
        parse(&early).unwrap_err(),
        vec![early_title(1), early_title(2)]
    );
}

#[test]
fn an_empty_or_a_long_section_is_refused() {
    let empty = guide(|heading| {
        if heading == "Read the task" {
            String::new()
        } else {
            String::from("Text.")
        }
    });
    assert_eq!(
        parse(&empty).unwrap_err(),
        vec![String::from("the section \"Read the task\" is empty")]
    );
    let at = guide(|_| "a".repeat(MAX_SECTION_CHARS));
    assert!(parse(&at).is_ok());
    let over = guide(|heading| {
        if heading == "Repair once" {
            "a".repeat(MAX_SECTION_CHARS + 1)
        } else {
            String::from("Text.")
        }
    });
    assert_eq!(
        parse(&over).unwrap_err(),
        vec![String::from(
            "the section \"Repair once\" has 1501 characters, over 1500"
        )]
    );
}

proptest! {
    /// Words with no slash, no dot and no tilde never read as a path.
    #[test]
    fn words_alone_never_name_a_path(words in "[A-Za-z ,;:!?()-]{0,200}") {
        prop_assert!(names_a_path(&words).is_none());
    }

    /// A guide that parses renders to a guide that parses the same.
    #[test]
    fn render_reads_back(body in "[A-Za-z][A-Za-z ,;-]{0,80}") {
        let sections = parse(&guide(|_| body.clone())).unwrap();
        prop_assert_eq!(parse(&render(&sections)).unwrap(), sections);
    }
}

#[test]
fn an_edit_replaces_one_section_and_keeps_the_others() {
    let text = render(
        &SECTIONS
            .into_iter()
            .map(|heading| Section {
                heading,
                body: format!("Old text of {heading}."),
            })
            .collect::<Vec<_>>(),
    );
    let edited = with_section(&text, "Check the result", "Run each check twice.")
        .unwrap_or_else(|problems| panic!("{problems:?}"));
    let sections = parse(&edited).unwrap_or_else(|problems| panic!("{problems:?}"));
    for section in sections {
        if section.heading == "Check the result" {
            assert_eq!(section.body, "Run each check twice.");
        } else {
            assert_eq!(section.body, format!("Old text of {}.", section.heading));
        }
    }
}

#[test]
fn an_edit_that_breaks_the_check_is_refused() {
    let text = render(
        &SECTIONS
            .into_iter()
            .map(|heading| Section {
                heading,
                body: String::from("Some text."),
            })
            .collect::<Vec<_>>(),
    );
    let refused = with_section(&text, "Repair once", "Open the file src/main.rs first.");
    assert!(refused.is_err(), "a path in the new body is refused");
    let refused = with_section(&text, "Repair once", "");
    assert!(refused.is_err(), "an empty section is refused");
    let long = "x".repeat(MAX_SECTION_CHARS + 1);
    assert!(with_section(&text, "Repair once", &long).is_err());
}

#[test]
fn a_heading_is_named_in_any_case() {
    assert_eq!(heading(" check THE result "), Some("Check the result"));
    assert_eq!(heading("Write a poem"), None);
}
