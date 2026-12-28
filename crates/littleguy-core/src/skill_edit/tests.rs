use proptest::prelude::*;

use super::*;

const BODY: &str = "Use it for notes.\n\n## Steps\n\n1. Read.\n\n```sh\n# not a heading\n```\n\n\
     <!-- lg:script lint -->\n## Script lint\n\nRun it.\n<!-- /lg:script lint -->\n\nThen stop.\n\n\
     ## Format\n\nBe short.";

fn base() -> SkillText {
    SkillText {
        description: String::from("Writes a note."),
        body: BODY.to_owned(),
    }
}

fn replace(heading: &str, text: &str) -> Change {
    Change::Replace {
        heading: heading.to_owned(),
        text: text.to_owned(),
    }
}

fn add(after: Option<&str>, heading: &str, text: &str) -> Change {
    Change::Add {
        after: after.map(str::to_owned),
        heading: heading.to_owned(),
        text: text.to_owned(),
    }
}

#[test]
fn a_fence_and_a_script_hold_no_heading() {
    assert_eq!(headings(BODY), ["", "Steps", "Format"]);
    let texts: Vec<String> = parts(BODY).iter().map(|part| part.lines.concat()).collect();
    assert_eq!(texts.concat(), BODY);
}

#[test]
fn a_replaced_section_keeps_its_heading_and_every_other_part() {
    let edited = apply(
        &base(),
        &replace("Format", "## Format\nStart with what changed."),
    )
    .unwrap();
    let expected = BODY.replace("Be short.", "Start with what changed.");
    assert_eq!(edited.body, expected);
    assert_eq!(edited.description, "Writes a note.");
    // The intro is a section, too.
    let edited = apply(&base(), &replace("", "Use it for a release.")).unwrap();
    assert_eq!(
        edited.body,
        BODY.replace("Use it for notes.", "Use it for a release.")
    );
}

#[test]
fn a_script_and_the_lines_after_it_outlive_the_section_before_it() {
    let edited = apply(&base(), &replace("Steps", "1. Ask.")).unwrap();
    assert!(!edited.body.contains("1. Read."), "{}", edited.body);
    let script = "<!-- lg:script lint -->\n## Script lint\n\nRun it.\n<!-- /lg:script lint -->";
    assert!(edited.body.contains(script), "{}", edited.body);
    assert!(edited.body.contains("Then stop."), "{}", edited.body);
    assert!(apply(&base(), &replace("Script lint", "Mine.")).is_err());
    let fake = replace("Format", "<!-- lg:script other -->");
    assert!(apply(&base(), &fake).unwrap_err().contains("script"));
}

#[test]
fn a_new_section_comes_after_the_one_it_names_or_last() {
    let last = apply(&base(), &add(None, "Check", "Read it once.")).unwrap();
    assert_eq!(last.body, format!("{BODY}\n\n## Check\n\nRead it once."));
    let first = apply(&base(), &add(Some(""), "### Check", "Read it once.")).unwrap();
    assert_eq!(headings(&first.body), ["", "Check", "Steps", "Format"]);
    assert!(first.body.contains("### Check\n"));
    // The script of a section stays with it.
    let after = apply(&base(), &add(Some("Steps"), "Check", "Read it once.")).unwrap();
    let place = |text: &str| after.body.find(text).unwrap();
    assert!(place("Then stop.") < place("## Check") && place("## Check") < place("## Format"));
    assert!(apply(&base(), &add(None, "Format", "x")).is_err());
    assert!(apply(&base(), &add(Some("None"), "Check", "x")).is_err());
}

#[test]
fn a_change_is_one_section_and_changes_something() {
    let remove = Change::Remove {
        heading: String::from("Format"),
    };
    assert_eq!(
        headings(&apply(&base(), &remove).unwrap().body),
        ["", "Steps"]
    );
    let two = replace("Format", "Be short.\n\n## More\n\nText.");
    assert!(apply(&base(), &two).unwrap_err().contains("one section"));
    let same = replace("Format", "Be short.");
    assert!(
        apply(&base(), &same)
            .unwrap_err()
            .contains("changes nothing")
    );
    assert!(apply(&base(), &replace("Format", " ")).is_err());
    let twice = SkillText {
        body: String::from("## A\n\n1\n\n## A\n\n2"),
        ..base()
    };
    assert!(
        apply(&twice, &replace("A", "3"))
            .unwrap_err()
            .contains("two sections")
    );
    let all = SkillText {
        body: String::from("Only this."),
        ..base()
    };
    let none = Change::Remove {
        heading: String::new(),
    };
    assert!(apply(&all, &none).unwrap_err().contains("no text"));
}

#[test]
fn a_description_changes_alone() {
    let change: Change =
        serde_json::from_str(r#"{"change": "description", "text": " Writes a release note. "}"#)
            .unwrap();
    let edited = apply(&base(), &change).unwrap();
    assert_eq!(edited.description, "Writes a release note.");
    assert_eq!(edited.body, BODY);
}

proptest! {
    /// The parts of any text give the text back, and a new last section
    /// keeps every one of them.
    #[test]
    fn no_text_is_lost(lines in prop::collection::vec(
        prop::sample::select(vec![
            "", "text", "## A", "### B", "```", "~~~~", "# c", "<!-- lg:script s -->",
            "<!-- /lg:script s -->", "<!-- lg:script t -->", "#no",
        ]), 0..20)) {
        let body = lines.join("\n");
        let texts: Vec<String> = parts(&body).iter().map(|part| part.lines.concat()).collect();
        prop_assert_eq!(&texts.concat(), &body);
        let base = SkillText { description: String::from("d"), body: body.clone() };
        let edited = apply(&base, &add(None, "New", "Text.")).unwrap();
        prop_assert!(edited.body.starts_with(body.trim()));
        prop_assert!(edited.body.ends_with("## New\n\nText."));
    }
}
