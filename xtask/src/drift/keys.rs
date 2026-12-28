//! Config keys in the docs that `lg.toml` no longer has.
//!
//! A reader copies `[tools] tick_writes` from a page and sets it. lg still
//! reads a retired key, so the config starts, but the page sent the reader
//! to the old way. So this check takes each key that a page names in
//! backticks, as `[section] key` or `[section]`, and looks for it in the
//! committed schema of `lg.toml`. `cargo xtask config-schema` keeps that
//! schema current, and the schema leaves out every retired key.
//!
//! The pages are the live docs: the root docs files, the top pages of
//! `docs/` and the comments of the Rust sources. An ADR and a roadmap
//! entry are records, so they keep the keys of their day.
//!
//! A line may name a retired key to say that it is retired. Such a line
//! holds one of [`RETIRED_MARKS`], and the check skips it. A name whose
//! first part is no section of `lg.toml`, such as `[u8]`, is no key.

use std::path::{Path, PathBuf};

use serde_json::Value;
use smop::prelude::*;

use super::{ROOT_DOCS, files_under, read};

/// The committed schema of `lg.toml`, from the repository root.
const SCHEMA: &str = "docs/config/lg-config.schema.json";
/// The directory of the Rust sources whose comments are docs.
const SOURCES: &str = "crates";
/// The words of a line that names a key to say that it is retired.
pub const RETIRED_MARKS: &[&str] = &["retired", "old key", "replaces"];
/// The most references that the check follows from one node of the schema.
const MAX_REFS: usize = 16;

/// The committed schema of `lg.toml`.
#[derive(Debug)]
pub struct Schema {
    root: Value,
}

/// What one section of the schema holds.
enum Section<'a> {
    /// The schema has no such section.
    Missing,
    /// A table with a fixed set of keys.
    Keys(&'a serde_json::Map<String, Value>),
    /// A table whose keys the owner picks, or a value that is no table.
    Open,
}

impl Schema {
    /// The schema in `text`.
    ///
    /// # Errors
    ///
    /// Fails when `text` is not JSON.
    pub fn parse(text: &str) -> Result<Self> {
        let root = serde_json::from_str(text).context("parse the schema of lg.toml")?;
        Ok(Self { root })
    }

    /// The node that `node` stands for: its reference, the item of an
    /// array, or the first branch of a choice that is a table.
    fn resolve<'a>(&'a self, mut node: &'a Value) -> &'a Value {
        for _ in 0..MAX_REFS {
            if let Some(name) = node
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|path| path.strip_prefix("#/$defs/"))
            {
                match self.root.get("$defs").and_then(|defs| defs.get(name)) {
                    Some(next) => node = next,
                    None => return node,
                }
            } else if let Some(items) = node.get("items") {
                node = items;
            } else if let Some(table) = ["anyOf", "oneOf", "allOf"]
                .iter()
                .filter_map(|choice| node.get(*choice).and_then(Value::as_array))
                .flatten()
                .find(|branch| {
                    let branch = self.resolve(branch);
                    branch.get("properties").is_some()
                })
            {
                node = table;
            } else {
                return node;
            }
        }
        node
    }

    /// The section at `path`, such as `permissions.caps`.
    fn section(&self, path: &str) -> Section<'_> {
        let mut node = self.resolve(&self.root);
        for part in path.split('.') {
            let Some(next) = node
                .get("properties")
                .and_then(Value::as_object)
                .and_then(|keys| keys.get(part))
            else {
                return if node.get("properties").is_some() {
                    Section::Missing
                } else {
                    Section::Open
                };
            };
            node = self.resolve(next);
        }
        node.get("properties")
            .and_then(Value::as_object)
            .map_or(Section::Open, Section::Keys)
    }

    /// Whether `name` is a top section of `lg.toml`.
    fn is_section(&self, name: &str) -> bool {
        self.resolve(&self.root)
            .get("properties")
            .and_then(|keys| keys.get(name))
            .is_some()
    }

    /// Why `[section] key`, or `[section]` alone, is not in the schema.
    /// `None` when it is.
    pub fn problem(&self, section: &str, key: Option<&str>) -> Option<String> {
        let shown = key.map_or_else(
            || format!("[{section}]"),
            |key| format!("[{section}] {key}"),
        );
        match self.section(section) {
            Section::Missing => Some(format!("`{shown}`: lg.toml has no section [{section}]")),
            Section::Keys(keys) => key
                .filter(|key| !keys.contains_key(*key))
                .map(|key| format!("`{shown}`: [{section}] has no key {key}")),
            Section::Open => None,
        }
    }
}

/// Each `[section] key` and bare `[section]` in backticks on `line`. A
/// name whose first part is no section of `schema` is left out.
pub fn keys_in<'a>(line: &'a str, schema: &Schema) -> Vec<(&'a str, Option<&'a str>)> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("`[") {
        rest = &rest[at + 2..];
        let open = rest.trim_start_matches('[');
        let name_end = open
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.'))
            .unwrap_or(open.len());
        let name = &open[..name_end];
        let after = open[name_end..].trim_start_matches(']');
        if name.is_empty()
            || !open[name_end..].starts_with(']')
            || !name.starts_with(|c: char| c.is_ascii_lowercase())
        {
            continue;
        }
        let first = name.split('.').next().unwrap_or(name);
        if !schema.is_section(first) {
            continue;
        }
        if after.starts_with('`') {
            found.push((name, None));
        } else if let Some(spaced) = after.strip_prefix(' ') {
            let key_end = spaced
                .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(spaced.len());
            if key_end > 0 {
                found.push((name, Some(&spaced[..key_end])));
            }
        }
    }
    found
}

/// The lines of `text` that are docs. Each line of a Rust file outside a
/// comment is code, so a Rust file gives only its comment lines.
fn doc_lines<'a>(path: &str, text: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
    let rust = Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"));
    text.lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line))
        .filter(move |(_, line)| !rust || line.trim_start().starts_with("//"))
}

/// Each key that `docs` names and `schema` does not, as `path:line`.
pub fn missing(docs: &[(String, String)], schema: &Schema) -> Vec<String> {
    let mut problems = Vec::new();
    for (path, text) in docs {
        for (number, line) in doc_lines(path, text) {
            let lower = line.to_lowercase();
            if RETIRED_MARKS.iter().any(|mark| lower.contains(mark)) {
                continue;
            }
            for (section, key) in keys_in(line, schema) {
                if let Some(problem) = schema.problem(section, key) {
                    problems.push(format!("{path}:{number}: {problem}"));
                }
            }
        }
    }
    problems
}

/// The live docs pages of the repository, with their text: the root docs
/// files and the top pages of `docs/`.
pub fn pages_of(root: &Path) -> Result<Vec<(String, String)>> {
    let mut paths: Vec<PathBuf> = ROOT_DOCS.iter().map(|name| root.join(name)).collect();
    let mut pages: Vec<PathBuf> = std::fs::read_dir(root.join(super::DOCS))
        .context("read docs")?
        .filter_map(|item| item.ok().map(|item| item.path()))
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    pages.sort();
    paths.extend(pages);
    paths.iter().map(|path| read(root, path)).collect()
}

/// The live docs files of the repository, with their text: the pages and
/// the Rust sources.
fn docs_of(root: &Path) -> Result<Vec<(String, String)>> {
    let mut docs = pages_of(root)?;
    for path in files_under(&root.join(SOURCES), &["rs"])? {
        docs.push(read(root, &path)?);
    }
    Ok(docs)
}

/// The problems of the repository at `root`, and the number of files read.
///
/// # Errors
///
/// Fails when a file cannot be read or the schema is not JSON.
pub fn problems(root: &Path) -> Result<(Vec<String>, usize)> {
    let schema = Schema::parse(&fs::read_string(root.join(SCHEMA))?)?;
    let docs = docs_of(root)?;
    Ok((missing(&docs, &schema), docs.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA_TEXT: &str = r##"{
      "$defs": {
        "Tools": { "type": "object", "properties": { "files": {}, "notes": {} } },
        "Caps": { "type": "object", "additionalProperties": { "type": "integer" } }
      },
      "type": "object",
      "properties": {
        "owner": { "type": "string" },
        "tools": { "anyOf": [ { "$ref": "#/$defs/Tools" }, { "type": "null" } ] },
        "permissions": {
          "type": "object",
          "properties": { "unattended": {}, "caps": { "$ref": "#/$defs/Caps" } }
        },
        "mcp": {
          "type": "object",
          "properties": {
            "server": { "type": "array", "items": { "type": "object", "properties": { "name": {} } } }
          }
        }
      }
    }"##;

    fn schema() -> Schema {
        Schema::parse(SCHEMA_TEXT).unwrap()
    }

    #[test]
    fn a_key_and_a_bare_section_are_found_in_backticks() {
        let schema = schema();
        assert_eq!(
            keys_in(
                "set `[tools] files = false` or `[permissions.caps]`.",
                &schema
            ),
            vec![("tools", Some("files")), ("permissions.caps", None)]
        );
        assert_eq!(
            keys_in("each `[[mcp.server]] name`", &schema),
            vec![("mcp.server", Some("name"))]
        );
    }

    #[test]
    fn a_name_of_no_section_is_no_key() {
        let schema = schema();
        assert_eq!(
            keys_in("a `[u8]` slice and `[1]` and [tools] files", &schema),
            Vec::new()
        );
    }

    #[test]
    fn a_retired_key_is_a_problem_with_its_place() {
        let docs = vec![(
            "README.md".to_owned(),
            "`[tools] files`\nset `[tools] tick_writes`\nsee `[gone]` and `[tools.tick_calls]`\n"
                .to_owned(),
        )];
        assert_eq!(
            missing(&docs, &schema()),
            vec![
                "README.md:2: `[tools] tick_writes`: [tools] has no key tick_writes".to_owned(),
                "README.md:3: `[tools.tick_calls]`: lg.toml has no section [tools.tick_calls]"
                    .to_owned(),
            ]
        );
    }

    #[test]
    fn a_key_of_an_open_table_passes() {
        let docs = vec![(
            "README.md".to_owned(),
            "`[permissions.caps] board_post` and `[permissions] unattended`\n".to_owned(),
        )];
        assert_eq!(missing(&docs, &schema()), Vec::<String>::new());
    }

    #[test]
    fn a_line_that_calls_a_key_retired_passes() {
        let docs = vec![(
            "src/a.rs".to_owned(),
            "//! The old keys `[tools] tick_writes` still load.\n".to_owned(),
        )];
        assert_eq!(missing(&docs, &schema()), Vec::<String>::new());
    }

    #[test]
    fn a_rust_file_gives_only_its_comments() {
        let docs = vec![(
            "src/a.rs".to_owned(),
            "let text = \"`[tools] gone`\";\n/// set `[tools] gone`\n".to_owned(),
        )];
        assert_eq!(
            missing(&docs, &schema()),
            vec!["src/a.rs:2: `[tools] gone`: [tools] has no key gone".to_owned()]
        );
    }

    #[test]
    fn the_docs_name_no_key_that_lg_toml_dropped() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or_else(|| Path::new("."));
        let (problems, _) = problems(root).unwrap();
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
}
