//! `cargo xtask roadmap`: the roadmap as one file per entry.
//!
//! Each entry of the roadmap is a file in `docs/roadmap/`. Parallel PRs add
//! different files, so they never edit the same lines. A shared table made
//! almost every PR conflict with the one that merged before it. So no table
//! is committed: this command prints it from the files.
//!
//! A new entry and a new ADR take a name, not a number. Two branches that
//! each took the next free number collided at merge. A name is chosen on the
//! branch and does not depend on the other branches. Numbers up to
//! `LAST_NUMBERED_ADR` keep their names, because links point at them.
//!
//! `check` runs in `cargo xtask ci` and in a test, so CI refuses a bad entry.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use smop::prelude::*;

/// The directory of the entries, from the repository root.
const ENTRIES: &str = "docs/roadmap";
/// The guide of the roadmap. It explains the files and holds no table.
const GUIDE: &str = "docs/roadmap.md";
/// The directory of the ADRs, from the repository root.
const ADRS: &str = "docs/adr";
/// The highest ADR number. A new ADR takes a name instead. This includes the
/// numbers that open PRs took before the names began.
const LAST_NUMBERED_ADR: u32 = 67;
/// ADR files that share a number from before the names began. Only these
/// files are exempt, so a third file with that number still fails.
const LEGACY_DUPLICATE_ADRS: &[&str] = &[
    "0052-an-unread-marker-for-news.md",
    "0052-san-mateo-in-the-tenant-database.md",
];

/// The state of a roadmap entry. The order is the order of the printed
/// table: open work first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// The entry that comes next.
    Next,
    /// Accepted, not started.
    Planned,
    /// Not accepted yet. It needs an ADR first.
    Idea,
    /// Merged.
    Done,
    /// Moved to another repository.
    Moved,
}

impl Status {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "next" => Some(Self::Next),
            "planned" => Some(Self::Planned),
            "idea" => Some(Self::Idea),
            "done" => Some(Self::Done),
            "moved" => Some(Self::Moved),
            _ => None,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Next => "Next",
            Self::Planned => "Planned",
            Self::Idea => "Idea",
            Self::Done => "Done",
            Self::Moved => "Moved",
        }
    }
}

/// One entry of the roadmap: the front matter and the text of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The file name without `.md`. It names the entry.
    pub slug: String,
    /// The milestone number of an entry from before the names began.
    pub id: Option<String>,
    /// The state of the entry.
    pub status: Status,
    /// The PR that delivered it, when one is known.
    pub pr: Option<u32>,
    /// What the entry delivers, in Markdown.
    pub text: String,
}

/// Tells whether `name` is lower-case words joined by single hyphens.
fn is_slug(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|word| {
            !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// Parses one entry file. `slug` is its file name without `.md`.
///
/// # Errors
///
/// Returns a message when the name is not a slug, the front matter is
/// missing or holds an unknown key, the status is unknown, or the text is
/// empty.
pub fn parse(slug: &str, source: &str) -> Result<Entry, String> {
    if !is_slug(slug) {
        return Err(format!(
            "{slug}.md: name the file with lower-case words and hyphens"
        ));
    }
    let rest = source
        .strip_prefix("---\n")
        .ok_or_else(|| format!("{slug}.md: start the file with a `---` line"))?;
    let (front, text) = rest
        .split_once("\n---\n")
        .ok_or_else(|| format!("{slug}.md: close the front matter with a `---` line"))?;
    let mut fields = BTreeMap::new();
    for line in front.lines().filter(|line| !line.trim().is_empty()) {
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| format!("{slug}.md: `{line}` is not `key: value`"))?;
        let key = key.trim();
        if !matches!(key, "id" | "status" | "pr") {
            return Err(format!(
                "{slug}.md: unknown key `{key}` (use id, status or pr)"
            ));
        }
        if fields.insert(key, value.trim()).is_some() {
            return Err(format!("{slug}.md: `{key}` appears twice"));
        }
    }
    let status_value = fields
        .get("status")
        .ok_or_else(|| format!("{slug}.md: give a status"))?;
    let status = Status::parse(status_value).ok_or_else(|| {
        format!("{slug}.md: status `{status_value}` is not next, planned, idea, done or moved")
    })?;
    let pr = fields
        .get("pr")
        .map(|value| {
            value
                .trim_start_matches('#')
                .parse::<u32>()
                .map_err(|_| format!("{slug}.md: pr `{value}` is not a number"))
        })
        .transpose()?;
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Err(format!("{slug}.md: say what the entry delivers"));
    }
    Ok(Entry {
        slug: slug.to_owned(),
        id: fields.get("id").map(|id| (*id).to_owned()),
        status,
        pr,
        text,
    })
}

/// A part of a milestone number, so that `M5.10` sorts after `M5.9`.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Text(String),
}

fn natural_key(value: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut chars = value.chars().peekable();
    while let Some(&first) = chars.peek() {
        let digit = first.is_ascii_digit();
        let mut run = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() != digit {
                break;
            }
            run.push(c);
            chars.next();
        }
        parts.push(run.parse().map_or(Part::Text(run), Part::Number));
    }
    parts
}

/// Sorts the entries for the table: by status, then numbered entries in
/// number order, then named entries by name.
pub fn sort(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        a.status
            .cmp(&b.status)
            .then_with(|| match (&a.id, &b.id) {
                (Some(x), Some(y)) => natural_key(x).cmp(&natural_key(y)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.slug.cmp(&b.slug))
    });
}

/// Renders the sorted entries as a Markdown table. Links stay relative to
/// `docs/roadmap/`.
pub fn table(entries: &[Entry]) -> String {
    let mut out = String::from("| Entry | Delivers | Status |\n|---|---|---|\n");
    for entry in entries {
        let name = entry.id.as_deref().unwrap_or(&entry.slug);
        let text = entry.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let status = entry.pr.map_or_else(
            || entry.status.label().to_owned(),
            |pr| format!("{} (#{pr})", entry.status.label()),
        );
        let _ = writeln!(
            out,
            "| [{name}]({}.md) | {} | {status} |",
            entry.slug,
            text.replace('|', "\\|")
        );
    }
    out
}

/// The relative link targets of a Markdown text, without their anchors.
fn relative_links(text: &str) -> Vec<&str> {
    text.match_indices("](")
        .filter_map(|(at, _)| {
            let rest = &text[at + 2..];
            let target = &rest[..rest.find(')')?];
            let target = target.split('#').next().unwrap_or_default();
            let external =
                target.is_empty() || target.contains("://") || target.starts_with("mailto:");
            (!external).then_some(target)
        })
        .collect()
}

/// Checks the entries against each other and against the files they link.
fn check_entries(root: &Path, entries: &[Entry]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut ids = BTreeMap::new();
    for entry in entries {
        if let Some(id) = &entry.id
            && let Some(other) = ids.insert(id.clone(), entry.slug.clone())
        {
            problems.push(format!("{}.md and {other}.md share id {id}", entry.slug));
        }
        for target in relative_links(&entry.text) {
            if !root.join(ENTRIES).join(target).exists() {
                problems.push(format!(
                    "{}.md links to {target}, which does not exist",
                    entry.slug
                ));
            }
        }
    }
    problems
}

/// Checks the names of the ADR files. `names` are the file names in
/// `docs/adr`.
fn check_adr_names(names: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut numbers: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
    for name in names {
        let Some(stem) = name.strip_suffix(".md") else {
            problems.push(format!("docs/adr/{name}: an ADR is a `.md` file"));
            continue;
        };
        let number = stem
            .split_once('-')
            .filter(|(prefix, _)| prefix.len() == 4)
            .and_then(|(prefix, rest)| Some((prefix.parse::<u32>().ok()?, rest)));
        match number {
            Some((number, rest)) => {
                if number > LAST_NUMBERED_ADR {
                    problems.push(format!(
                        "docs/adr/{name}: ADR numbers stop at {LAST_NUMBERED_ADR:04}. Name it `{rest}.md`"
                    ));
                }
                numbers.entry(number).or_default().push(name);
            }
            None if is_slug(stem) => {}
            None => problems.push(format!(
                "docs/adr/{name}: name an ADR with lower-case words and hyphens"
            )),
        }
    }
    for (number, files) in numbers {
        let shared: Vec<_> = files
            .into_iter()
            .filter(|name| !LEGACY_DUPLICATE_ADRS.contains(name))
            .collect();
        let legacy = LEGACY_DUPLICATE_ADRS
            .iter()
            .any(|name| name.starts_with(&format!("{number:04}-")));
        if shared.len() > 1 || (legacy && !shared.is_empty()) {
            problems.push(format!(
                "ADR {number:04} names {}. Name a new ADR without a number",
                shared.join(" and ")
            ));
        }
    }
    problems
}

/// Tells whether the guide holds a table row. A row there is an entry in
/// the old shape, from a branch made before the files.
fn guide_has_table(guide: &str) -> bool {
    guide.lines().any(|line| line.trim_start().starts_with('|'))
}

/// Reads every entry of `docs/roadmap/`.
fn read_entries(root: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut problems = Vec::new();
    for item in std::fs::read_dir(root.join(ENTRIES)).context("read docs/roadmap")? {
        let path = item?.path();
        let Some(slug) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".md"))
        else {
            problems.push(format!("{}: an entry is a `.md` file", path.display()));
            continue;
        };
        match parse(slug, &std::fs::read_to_string(&path)?) {
            Ok(entry) => entries.push(entry),
            Err(problem) => problems.push(problem),
        }
    }
    if !problems.is_empty() {
        bail!("the roadmap has problems:\n{}", problems.join("\n"));
    }
    Ok(entries)
}

/// Checks every entry, the guide and the ADR names.
///
/// # Errors
///
/// Returns each problem found, one per line.
pub fn check(root: &Path) -> Result<()> {
    let entries = read_entries(root)?;
    let mut problems = check_entries(root, &entries);
    if guide_has_table(&std::fs::read_to_string(root.join(GUIDE))?) {
        problems.push(format!(
            "{GUIDE} holds a table row. Add a file in {ENTRIES}/ instead"
        ));
    }
    let mut names = Vec::new();
    for item in std::fs::read_dir(root.join(ADRS)).context("read docs/adr")? {
        names.push(item?.file_name().to_string_lossy().into_owned());
    }
    problems.extend(check_adr_names(&names));
    if !problems.is_empty() {
        bail!("the roadmap has problems:\n{}", problems.join("\n"));
    }
    Ok(())
}

/// Checks the roadmap and prints its table.
///
/// # Errors
///
/// Returns the problems of `check`.
pub fn print(root: &Path) -> Result<()> {
    check(root)?;
    let mut entries = read_entries(root)?;
    sort(&mut entries);
    print!("{}", table(&entries));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(slug: &str, id: Option<&str>, status: Status) -> Entry {
        Entry {
            slug: slug.to_owned(),
            id: id.map(ToOwned::to_owned),
            status,
            pr: None,
            text: "Text".to_owned(),
        }
    }

    #[test]
    fn an_entry_parses_its_front_matter_and_text() {
        let entry = parse(
            "z26-skills",
            "---\nid: Z26\nstatus: done\npr: #36\n---\n\nSkills in the workspace.\n",
        )
        .unwrap();
        assert_eq!(entry.id.as_deref(), Some("Z26"));
        assert_eq!(entry.status, Status::Done);
        assert_eq!(entry.pr, Some(36));
        assert_eq!(entry.text, "Skills in the workspace.");
    }

    #[test]
    fn a_new_entry_needs_only_a_status() {
        let entry = parse("wake-timeline", "---\nstatus: planned\n---\nA page.\n").unwrap();
        assert_eq!(entry.id, None);
        assert_eq!(entry.pr, None);
    }

    #[test]
    fn a_bad_entry_says_what_is_wrong() {
        let cases = [
            ("Bad_Name", "---\nstatus: done\n---\nText\n", "lower-case"),
            ("a", "status: done\nText\n", "start the file"),
            ("a", "---\nstatus: done\nText\n", "close the front matter"),
            ("a", "---\nstatus: shipped\n---\nText\n", "is not next"),
            ("a", "---\nid: Z1\n---\nText\n", "give a status"),
            (
                "a",
                "---\nstatus: done\norder: 3\n---\nText\n",
                "unknown key",
            ),
            ("a", "---\nstatus: done\nstatus: next\n---\nText\n", "twice"),
            (
                "a",
                "---\nstatus: done\npr: soon\n---\nText\n",
                "not a number",
            ),
            ("a", "---\nstatus: done\n---\n\n", "delivers"),
            ("a", "---\nstatus\n---\nText\n", "key: value"),
        ];
        for (slug, source, expected) in cases {
            let error = parse(slug, source).unwrap_err();
            assert!(error.contains(expected), "{source:?}: {error}");
        }
    }

    #[test]
    fn the_table_puts_open_work_first_and_numbers_in_order() {
        let mut entries = vec![
            entry("named", None, Status::Planned),
            entry("m5-10", Some("M5.10"), Status::Done),
            entry("m5-9", Some("M5.9"), Status::Done),
            entry("z20", Some("Z20"), Status::Planned),
            entry("next", None, Status::Next),
        ];
        sort(&mut entries);
        let order: Vec<_> = entries.iter().map(|e| e.slug.as_str()).collect();
        assert_eq!(order, ["next", "z20", "named", "m5-9", "m5-10"]);
    }

    #[test]
    fn the_table_shows_the_pr_and_escapes_pipes() {
        let mut done = entry("z1", Some("Z1"), Status::Done);
        done.pr = Some(2);
        done.text = "A | B\nC".to_owned();
        let table = table(&[done, entry("idea", None, Status::Idea)]);
        assert!(table.contains("| [Z1](z1.md) | A \\| B C | Done (#2) |"));
        assert!(table.contains("| [idea](idea.md) | Text | Idea |"));
    }

    #[test]
    fn links_skip_web_pages_and_anchors() {
        let text = "[a](../adr/x.md#s) [b](https://x.y/z) [c](#top) [d](mailto:a@b)";
        assert_eq!(relative_links(text), ["../adr/x.md"]);
    }

    #[test]
    fn a_shared_id_and_a_broken_link_are_problems() {
        let mut broken = entry("b", Some("Z1"), Status::Done);
        broken.text = "[x](../adr/none.md)".to_owned();
        let problems = check_entries(
            Path::new("/nowhere"),
            &[entry("a", Some("Z1"), Status::Done), broken],
        );
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn a_new_adr_takes_a_name_not_a_number() {
        let next = format!("{:04}-next-thing.md", LAST_NUMBERED_ADR + 1);
        let names = [
            "0001-first.md".to_owned(),
            "named-adr.md".to_owned(),
            next,
            "Bad Name.md".to_owned(),
            "notes.txt".to_owned(),
        ];
        let problems = check_adr_names(&names);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].contains("Name it `next-thing.md`"));
    }

    #[test]
    fn two_adrs_with_one_number_are_a_problem() {
        let problems = check_adr_names(&["0002-a.md".to_owned(), "0002-b.md".to_owned()]);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn a_new_file_on_a_legacy_shared_number_is_a_problem() {
        let mut names: Vec<String> = LEGACY_DUPLICATE_ADRS
            .iter()
            .map(|n| (*n).to_owned())
            .collect();
        assert_eq!(check_adr_names(&names), Vec::<String>::new());
        if let Some(first) = LEGACY_DUPLICATE_ADRS.first() {
            names.push(format!("{}-a-third-one.md", &first[..4]));
            assert_eq!(check_adr_names(&names).len(), 1);
        }
    }

    #[test]
    fn a_table_row_in_the_guide_is_a_problem() {
        assert!(guide_has_table("# Roadmap\n\n| Z1 | x | Done |\n"));
        assert!(!guide_has_table("# Roadmap\n\nEach entry is a file.\n"));
    }

    #[test]
    fn the_roadmap_of_this_repository_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        check(root).unwrap();
    }
}
