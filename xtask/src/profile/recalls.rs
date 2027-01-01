//! The search phase of `cargo xtask profile daemon --recalls N`: the owner
//! searches the memory N times.
//!
//! A search runs on the loop of a socket and on the blocking threads of the
//! memory store, so no one function holds its cost. The phase dumps the
//! counts of callgrind before and after the searches instead. The dump
//! between the two is the profile of the searches.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use smop::prelude::*;

/// The skills of an agent that searches. A search first brings the mirror
/// of the skills in the memory level with their folder.
const SKILLS: u32 = 30;

/// How many skills the agent of a run with `--skills asked` and
/// `--recalls recalls` keeps.
pub const fn skills(asked: u32, recalls: u32) -> u32 {
    if asked == 0 && recalls > 0 {
        SKILLS
    } else {
        asked
    }
}

/// Writes `count` skills of the agent under `home`, about 3 KB each.
pub fn add_skills(home: &Path, count: u32) -> Result<()> {
    for n in 0..count {
        let folder = home.join("skills").join(format!("job-{n}"));
        fs::create_dir_all(&folder)?;
        let mut text = format!(
            "---\nname: job-{n}\ndescription: How to do job {n}, a release or a report.\n---\n\n"
        );
        for step in 0..40 {
            let part = step * (n + 1);
            writeln!(
                text,
                "- Step {step}: check part {part} of the job, then write what changed."
            )?;
        }
        fs::write_string(folder.join("SKILL.md"), text)?;
    }
    Ok(())
}

/// The profile of the searches in the folder `out`. It is the second dump.
pub fn profile(out: &Path) -> PathBuf {
    out.join("daemon.callgrind.out.2")
}

/// Runs `search` `count` times. `profiled` is the folder of the profiles
/// and the process of callgrind. The first search embeds each skill, once
/// for the life of the memory, so it runs before the count.
pub fn run(
    count: u32,
    profiled: Option<(&PathBuf, u32)>,
    search: impl Fn(u32) -> Result<()>,
) -> Result<()> {
    search(count)?;
    let dump = || {
        profiled.map_or(Ok(()), |(_, pid)| {
            sh::cmd("callgrind_control")
                .args(["--dump", &pid.to_string()])
                .run()
        })
    };
    dump()?;
    for n in 0..count {
        search(n)?;
    }
    dump()?;
    if let Some((out, _)) = profiled {
        let path = profile(out);
        ensure!(path.is_file(), "callgrind wrote no {}", path.display());
    }
    Ok(())
}

/// The line of the summary on `count` searches: the cost of the whole
/// daemon while they ran, without its ticks, for each search.
pub fn line(tree: &str, count: u32) -> Option<String> {
    let total: u64 = tree
        .lines()
        .find(|line| line.contains("PROGRAM TOTALS"))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|cost| cost.replace(',', "").parse().ok())?;
    let ticks = super::per_call(tree, super::TICK_FN).map_or(0, |(cost, _)| cost);
    let each = total.saturating_sub(ticks).checked_div(count.into())?;
    Some(format!("recall: {each} instructions each"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn the_line_leaves_out_the_ticks() {
        let tree = "\
10,500 (100.0%)  PROGRAM TOTALS

   500 ( 4.76%)  < /src/daemon.rs:serve (2x) [/lg]
   500 ( 4.76%)  *  /src/daemon.rs:<lg::daemon::Daemon>::tick::{closure#0} [/lg]
";
        assert_eq!(
            line(tree, 10).as_deref(),
            Some("recall: 1000 instructions each")
        );
        assert_eq!(line(tree, 0), None);
        assert_eq!(line("", 10), None);
    }

    #[test]
    fn a_search_runs_before_the_count() -> Result<()> {
        let seen = RefCell::new(Vec::new());
        run(2, None, |n| {
            seen.borrow_mut().push(n);
            Ok(())
        })?;
        assert_eq!(seen.into_inner(), [2, 0, 1]);
        Ok(())
    }

    #[test]
    fn a_search_run_has_skills_and_another_has_the_ones_it_asks_for() {
        assert_eq!(skills(0, 0), 0);
        assert_eq!(skills(0, 10), SKILLS);
        assert_eq!(skills(4, 10), 4);
        assert_eq!(skills(60, 0), 60);
    }

    #[test]
    fn each_skill_has_a_file_with_its_name() -> Result<()> {
        let home = tempfile::tempdir()?;
        add_skills(home.path(), SKILLS)?;
        let text = fs::read_string(home.path().join("skills/job-29/SKILL.md"))?;
        assert!(text.starts_with("---\nname: job-29\n"), "{text}");
        Ok(())
    }
}
