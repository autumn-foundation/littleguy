use littleguy_core::script_usage::{Arg, Exit, Usage};

use super::{Doc, fill, hand_edit, named, section};

fn walk() -> Doc {
    Doc {
        runtime: String::from("sh"),
        sha256: String::from("0123456789abcdef"),
        usage: Some(Usage {
            args: vec![
                Arg {
                    name: String::from("repo"),
                    pattern: String::from("[a-z]+/[a-z]+|x"),
                    required: true,
                },
                Arg {
                    name: String::from("depth"),
                    pattern: String::from("[0-9]"),
                    required: false,
                },
            ],
            exits: vec![Exit {
                code: 0,
                meaning: String::from("walked"),
            }],
        }),
        unnamed: vec![7],
    }
}

fn docs(name: &str) -> Option<Doc> {
    (name == "walk-repo").then(walk)
}

#[test]
fn the_section_names_the_interface_that_run_script_enforces() {
    let text = section("walk-repo", Some(&walk()));
    assert!(text.starts_with("## Script walk-repo\n\n"), "{text}");
    assert!(
        text.contains("Runtime `sh`, sha256 `0123456789ab`."),
        "{text}"
    );
    assert!(text.contains("Usage: `<repo> [depth]`"), "{text}");
    // A `|` in a pattern stays inside its cell.
    assert!(
        text.contains("| repo | yes | `[a-z]+/[a-z]+\\|x` |"),
        "{text}"
    );
    assert!(text.contains("| depth | no | `[0-9]` |"), "{text}");
    assert!(text.contains("| 0 | walked |"), "{text}");
    assert!(
        text.contains("Warning: runs returned exit code 7, which the usage does not name."),
        "{text}"
    );
    assert!(section("gone", None).contains("No accepted script has this name"));
    let mut bare = walk();
    bare.usage = None;
    assert!(section("walk-repo", Some(&bare)).contains("No declared usage"));
}

#[test]
fn a_marker_gets_its_section_and_the_rest_stays() {
    let body = "# Walk\n\nFirst read the repo.\n<!-- lg:script walk-repo -->\nThen report.\n";
    let filled = fill(body, &docs);
    assert!(
        filled.starts_with(
            "# Walk\n\nFirst read the repo.\n<!-- lg:script walk-repo -->\n## Script walk-repo\n"
        ),
        "{filled}"
    );
    assert!(
        filled.ends_with("<!-- /lg:script walk-repo -->\nThen report.\n"),
        "{filled}"
    );
    // Filling again changes nothing, and the filled text is no hand edit.
    assert_eq!(fill(&filled, &docs), filled);
    assert_eq!(hand_edit(&filled, &docs), None);
    assert_eq!(named(&filled), ["walk-repo"]);
}

#[test]
fn a_changed_script_rewrites_its_section() {
    let filled = fill("<!-- lg:script walk-repo -->", &docs);
    let newer = |name: &str| {
        docs(name).map(|mut doc| {
            doc.sha256 = String::from("ffffffffffffffff");
            doc
        })
    };
    let again = fill(&filled, &newer);
    assert!(again.contains("sha256 `ffffffffffff`"), "{again}");
    assert!(!again.contains("0123456789ab"), "{again}");
    assert_eq!(again.matches("## Script walk-repo").count(), 1, "{again}");
}

#[test]
fn a_hand_edit_inside_the_markers_is_found() {
    let filled = fill("<!-- lg:script walk-repo -->\n", &docs);
    let edited = filled.replace("| 0 | walked |", "| 0 | walked, and anything goes |");
    assert_eq!(hand_edit(&edited, &docs).as_deref(), Some("walk-repo"));
    // A section of a script that does not exist says so, and an edit of
    // it is an edit too.
    let gone = fill("<!-- lg:script gone -->", &docs);
    assert_eq!(hand_edit(&gone, &docs), None);
    let claimed = gone.replace("No accepted script has this name", "It deletes the repo");
    assert_eq!(hand_edit(&claimed, &docs).as_deref(), Some("gone"));
    // An open marker alone, or a pair with nothing between, holds
    // nothing to edit: both ask for the section.
    assert_eq!(hand_edit("<!-- lg:script walk-repo -->", &docs), None);
    let empty = "<!-- lg:script walk-repo -->\n\n<!-- /lg:script walk-repo -->";
    assert_eq!(hand_edit(empty, &docs), None);
    assert_eq!(fill(empty, &docs), filled.trim_end());
}

#[test]
fn markers_pair_by_name_and_a_stray_close_is_text() {
    let body = "<!-- lg:script a -->\n<!-- lg:script walk-repo -->\nx\n<!-- /lg:script walk-repo -->\n<!-- /lg:script a -->";
    assert_eq!(named(body), ["a", "walk-repo"]);
    let filled = fill(body, &docs);
    // `a` had no close before the next marker, so it gets one, and the
    // close of `a` at the end stays as text.
    assert_eq!(
        filled.matches("<!-- /lg:script a -->").count(),
        2,
        "{filled}"
    );
    assert_eq!(filled.matches("## Script walk-repo").count(), 1, "{filled}");
    assert!(!filled.contains("\nx\n"), "{filled}");
    // A marker with a space in its name, or none, is text.
    assert_eq!(
        named("<!-- lg:script a b -->\n<!-- lg:script -->"),
        Vec::<String>::new()
    );
}
