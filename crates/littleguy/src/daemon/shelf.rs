//! The shelf of the owner (ADR `the-owner-sees-which-skills-earn-their-place`).
//!
//! The skills folder holds each kept skill. The gate log records each
//! skill that a message op or a tick loaded. This read sets the two side by side:
//! each skill with the ops of a window that loaded it, and the skills that
//! no op read. It changes nothing.
//!
//! The gate log keeps the newest rows only. When it is full and its oldest
//! row is in the window, older loads of the window are gone, and the
//! answer says so.

use std::path::Path;
use std::time::SystemTime;

use anyhow::Result;
use littleguy_core::Config;
use littleguy_core::shelf::{Kept, Loads, days_of, listing_chars, since_ms, tally};
use littleguy_stores::SqliteStores;
use littleguy_stores::gate_log::MAX_ROWS;

use crate::protocol::Response;

/// The shelf of the skills in `dir` beside the gate log of `stores`, for
/// a window of `days` days up to `now_ms`. With no stores, no op loaded a
/// skill.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
pub(super) fn answer(
    config: &Config,
    dir: Option<&Path>,
    has_refine: bool,
    stores: Option<&SqliteStores>,
    days: Option<u32>,
    now_ms: i64,
) -> Result<Response> {
    if let Some(message) = super::skills::off_for(dir.is_some(), has_refine) {
        return Ok(Response::Off { message });
    }
    let days = days_of(days);
    let since = since_ms(now_ms, days);
    let catalog = cfg!(feature = "skill-catalog") && config.skills.catalog_on();
    let kept: Vec<Kept> = match dir {
        Some(dir) => crate::skills::load(dir)?
            .skills
            .iter()
            .map(|skill| Kept {
                name: skill.name.clone(),
                changed_ms: changed_ms(&skill.path),
                listed: littleguy_core::catalog::lists_skill(
                    catalog,
                    config.skills.catalog_keep.contains(&skill.name),
                ),
                listing_chars: listing_chars(&skill.name, &skill.description),
            })
            .collect(),
        None => Vec::new(),
    };
    let (loads, partial) = match stores {
        Some(stores) => {
            let loads = stores
                .skill_uses(since)?
                .into_iter()
                .map(|row| Loads {
                    name: row.name,
                    loaded: row.loaded,
                    named: row.named,
                    last_ms: row.last_loaded_ms,
                })
                .collect();
            let reach = stores.gate_log_reach()?;
            let full = i64::try_from(reach.rows).is_ok_and(|rows| rows >= MAX_ROWS);
            (
                loads,
                full && reach.oldest_ms.is_some_and(|oldest| oldest > since),
            )
        }
        None => (Vec::new(), false),
    };
    Ok(Response::Shelf {
        now_ms,
        days,
        partial,
        catalog,
        shelf: tally(&kept, &loads, since, now_ms),
    })
}

/// When the file at `path` last changed, in epoch milliseconds. `None`
/// when the file system does not say.
fn changed_ms(path: &Path) -> Option<i64> {
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()?;
    let since_epoch = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    i64::try_from(since_epoch.as_millis()).ok()
}

#[cfg(test)]
mod tests {
    use littleguy_core::shelf::{DAY_MS, Standing};
    use littleguy_stores::gate_log::Load;

    use super::*;

    fn write_skill(dir: &Path, name: &str, age_days: u64) {
        let folder = dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("SKILL.md");
        std::fs::write(
            &file,
            crate::skills::render(name, "Does one thing well.", "Step one.", None),
        )
        .unwrap();
        let then = SystemTime::now() - std::time::Duration::from_secs(age_days * 86_400);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(then)
            .unwrap();
    }

    fn config() -> Config {
        Config::for_owner(littleguy_core::OwnerName::new("mark").unwrap())
    }

    fn load(at_ms: i64, name: &str, loaded: bool) -> Load {
        Load {
            at_ms,
            fingerprint: String::from("off"),
            kind: String::from("skill"),
            name: name.to_owned(),
            p: None,
            routed: !loaded,
            loaded,
            message: None,
        }
    }

    fn parts(response: Response) -> (u32, bool, bool, littleguy_core::shelf::Shelf) {
        match response {
            Response::Shelf {
                days,
                partial,
                catalog,
                shelf,
                ..
            } => (days, partial, catalog, shelf),
            other => panic!("not the shelf: {other:?}"),
        }
    }

    #[test]
    fn the_shelf_sets_each_skill_beside_its_loads() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(dir.path(), "read-a-page", 60);
        write_skill(dir.path(), "weekly-review", 60);
        write_skill(dir.path(), "draft-reply", 2);
        let stores = SqliteStores::open_in_memory().unwrap();
        let now = jiff::Timestamp::now().as_millisecond();
        stores
            .record_loads(&[
                load(now - 40 * DAY_MS, "weekly-review", true),
                load(now - 3 * DAY_MS, "read-a-page", true),
                load(now - DAY_MS, "read-a-page", true),
                load(now - DAY_MS, "weekly-review", false),
            ])
            .unwrap();
        let mut config = config();
        config.skills.catalog_keep = vec![String::from("weekly-review")];
        let (days, partial, catalog, shelf) =
            parts(answer(&config, Some(dir.path()), true, Some(&stores), None, now).unwrap());
        assert_eq!(days, 28);
        assert!(!partial);
        assert_eq!(catalog, cfg!(feature = "skill-catalog"));
        let rows: Vec<(&str, Standing, u64, u64, bool)> = shelf
            .rows
            .iter()
            .map(|row| {
                (
                    row.name.as_str(),
                    row.standing,
                    row.loaded,
                    row.named,
                    row.listed,
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("weekly-review", Standing::Idle, 0, 1, true),
                ("draft-reply", Standing::Fresh, 0, 0, !catalog),
                ("read-a-page", Standing::Used, 2, 0, !catalog),
            ],
            "the load of 40 days ago is out of the window"
        );
        assert_eq!(shelf.idle, 1);
        assert_eq!(
            shelf.idle_listing_chars,
            listing_chars("weekly-review", "Does one thing well."),
            "a core skill sits in each prompt"
        );
    }

    #[test]
    fn a_trimmed_log_marks_the_window_partial() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(dir.path(), "triage", 60);
        let stores = SqliteStores::open_in_memory().unwrap();
        let now = jiff::Timestamp::now().as_millisecond();
        let rows: Vec<Load> = (0..=MAX_ROWS)
            .map(|n| load(now - DAY_MS + n, "triage", true))
            .collect();
        stores.record_loads(&rows).unwrap();
        let (_, partial, _, shelf) = parts(
            answer(
                &config(),
                Some(dir.path()),
                true,
                Some(&stores),
                Some(7),
                now,
            )
            .unwrap(),
        );
        assert!(partial);
        assert_eq!(shelf.rows[0].loaded, u64::try_from(MAX_ROWS).unwrap());
    }

    #[test]
    fn no_folder_or_no_refine_is_off() {
        let off = answer(&config(), None, true, None, None, 0).unwrap();
        assert!(matches!(off, Response::Off { message } if message.contains("folder")));
        let dir = tempfile::tempdir().unwrap();
        let off = answer(&config(), Some(dir.path()), false, None, None, 0).unwrap();
        assert!(matches!(off, Response::Off { message } if message.contains("[refine]")));
    }

    #[test]
    fn no_stores_leave_each_old_skill_idle() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(dir.path(), "triage", 120);
        let now = jiff::Timestamp::now().as_millisecond();
        let (days, partial, _, shelf) =
            parts(answer(&config(), Some(dir.path()), true, None, Some(400), now).unwrap());
        assert_eq!(days, 90);
        assert!(!partial);
        assert_eq!(shelf.rows[0].standing, Standing::Idle);
    }
}
