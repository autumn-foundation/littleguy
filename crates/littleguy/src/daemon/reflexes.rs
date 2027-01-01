//! The reflexes of the owner (ADR `a-reflex-answers-a-move`): what each one
//! does, whether it changes anything, and its switch.

use anyhow::Result;
use littleguy_core::reflex_rules::Reflex;
use littleguy_core::reflex_verdict::{Switch, verdict};
use littleguy_stores::SqliteStores;

use crate::protocol::{ReflexView, Response};
use crate::reflexes::measure::{self, Measured};

/// The index reflex that is built in, until the fleet brings its own (ADR
/// `a-code-search-asks-the-index`).
#[cfg(feature = "index-reflex")]
const INDEX: Shown<'static> = Shown {
    measured: measure::INDEX,
    words: None,
};

/// A reflex in the list.
struct Shown<'a> {
    measured: Measured<'a>,
    /// The rule of the config. `None` for the one that is built in.
    words: Option<&'a Reflex>,
}

impl Shown<'_> {
    /// When it speaks, what it adds and its aim, in words for the owner.
    fn words(&self) -> [String; 3] {
        self.words.map_or_else(
            || {
                [
                    "a script of a project searches the code for a name",
                    "the result also gets what the shared index knows about that name",
                    "the assistant does not search for a name again in that task",
                ]
                .map(String::from)
            },
            |reflex| {
                [
                    format!("the assistant {}", reflex.when.words()),
                    format!("the result also {}", reflex.then.words()),
                    reflex.expect.words(),
                ]
            },
        )
    }
}

/// Whether the index reflex that is built in runs. A reflex of the config
/// with its name takes its place, and its switch with it.
#[cfg(feature = "index-reflex")]
pub(super) fn index_is_built_in(rules: &[Reflex]) -> bool {
    !rules
        .iter()
        .any(|reflex| reflex.name == measure::INDEX.name)
}

/// Each reflex: the ones of the config, and the one that is built in.
fn all(rules: &[Reflex]) -> Vec<Shown<'_>> {
    let shown = rules.iter().map(|reflex| Shown {
        measured: Measured::of(reflex, measure::version(reflex)),
        words: Some(reflex),
    });
    #[cfg(feature = "index-reflex")]
    let shown = shown.chain(index_is_built_in(rules).then_some(INDEX));
    shown.collect()
}

/// Each reflex of `rules` and of the build, with its switch and its numbers
/// in `stores`.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn list(rules: &[Reflex], stores: Option<&SqliteStores>) -> Result<Response> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let reflexes = all(rules)
        .iter()
        .map(|shown| {
            let Measured { name, version, .. } = shown.measured;
            let standing = match stores {
                Some(stores) => stores.reflex_standing(name, version, now_ms)?,
                None => littleguy_stores::reflex_log::Standing::default(),
            };
            let arms = shown.measured.arms(&standing);
            let [when, then, expect] = shown.words();
            Ok(ReflexView {
                name: name.to_owned(),
                when,
                then,
                expect,
                switch: standing.switch,
                verdict: verdict(arms),
                arms,
                young: standing.young,
                chars: standing.chars,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Response::Reflexes { reflexes })
}

/// The rule `name` of `rules`, or why it cannot run over the past calls.
pub(super) fn named(rules: &[Reflex], name: &str) -> Result<Vec<Reflex>, String> {
    let found = rules.iter().find(|rule| rule.name == name);
    found
        .map(|rule| vec![rule.clone()])
        .ok_or_else(|| format!("no rule with the name `{name}` can run over the past calls"))
}

/// The reflexes of the skill draft `id`, or why it has none to try.
///
/// # Errors
///
/// Returns an error when the store cannot be read.
#[cfg(feature = "skills")]
pub(super) fn of_draft(
    stores: Option<&SqliteStores>,
    id: i64,
) -> Result<Result<Vec<Reflex>, String>> {
    let draft = stores.map(|stores| stores.skill_draft(id)).transpose()?;
    let Some(draft) = draft.flatten() else {
        return Ok(Err(format!("no skill draft has the number {id}")));
    };
    Ok(littleguy_core::reflex_skill::of_skill(
        &draft.name,
        &draft.body,
    ))
}

/// Turns the switch of the reflex `name` to `switch`.
///
/// # Errors
///
/// Returns an error when the store cannot write.
pub(super) fn set(
    rules: &[Reflex],
    stores: &SqliteStores,
    name: &str,
    switch: Switch,
) -> Result<Response> {
    if !all(rules).iter().any(|shown| shown.measured.name == name) {
        return Ok(Response::Error {
            message: format!("no reflex has the name `{name}`"),
        });
    }
    stores.set_reflex(name, switch)?;
    tracing::info!(
        reflex = name,
        switch = switch.word(),
        "the owner set a reflex"
    );
    let what = match switch {
        Switch::Off => "stays silent from now on",
        Switch::On => "is measured again from zero",
        Switch::Kept => "speaks each time from now on",
    };
    Ok(Response::Noted {
        text: format!("The reflex `{name}` {what}."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two reflexes, one that wants a move and one that wants none.
    fn rules() -> Vec<Reflex> {
        let text = "owner = 'mark'\n\
            [[reflex]]\nname = 'linker'\nwhen = { move = 'fails' }\nthen = { skill = 'link' }\n\
            [[reflex]]\nname = 'index'\nwhen = { move = 'searches', symbol = true }\n\
            then = { ask = { tool = 'x__look' } }\n\
            expect_none = { move = 'searches', symbol = true }\n";
        littleguy_core::Config::parse(text).unwrap().reflex
    }

    fn views(rules: &[Reflex], stores: &SqliteStores) -> Vec<ReflexView> {
        let Response::Reflexes { reflexes } = list(rules, Some(stores)).unwrap() else {
            panic!("no list");
        };
        reflexes
    }

    #[test]
    fn an_unknown_reflex_has_no_switch() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let answer = set(&rules(), &stores, "gone", Switch::Off).unwrap();
        assert!(matches!(answer, Response::Error { message } if message.contains("`gone`")));
    }

    #[test]
    fn a_try_takes_a_rule_by_its_name() {
        let found = named(&rules(), "linker").unwrap();
        assert_eq!(found, rules()[..1]);
        assert!(named(&rules(), "gone").unwrap_err().contains("`gone`"));
    }

    #[cfg(feature = "skills")]
    #[test]
    fn a_draft_that_does_not_wait_has_nothing_to_try() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let why = of_draft(Some(&stores), 7).unwrap().unwrap_err();
        assert!(why.contains("number 7"));
    }

    #[test]
    fn the_list_shows_the_rules_of_the_config_with_their_switch() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let rules = rules();
        for switch in [Switch::Off, Switch::Kept, Switch::On] {
            let answer = set(&rules, &stores, "linker", switch).unwrap();
            assert!(matches!(answer, Response::Noted { .. }));
            let views = views(&rules, &stores);
            // The index reflex of the config takes the place of the one
            // that is built in.
            let names: Vec<&str> = views.iter().map(|view| view.name.as_str()).collect();
            assert_eq!(names, ["linker", "index"]);
            assert_eq!(views[0].switch, switch);
            assert_eq!(views[1].switch, Switch::On);
        }
        let first = &views(&rules, &stores)[0];
        assert_eq!(
            first.when,
            "the assistant runs a command in a script that fails"
        );
        assert_eq!(first.then, "the result also names the skill `link`");
        assert!(first.expect.contains("loads the skill `link`"));
    }

    #[test]
    fn an_op_with_the_wanted_move_counts_as_done() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let rules = rules();
        for reflex in &rules {
            stores
                .record_reflex(&littleguy_stores::reflex_log::Said {
                    at_ms: 0,
                    reflex: &reflex.name,
                    version: measure::version(reflex),
                    run: "a",
                    held: false,
                    chars: 9,
                })
                .unwrap();
            stores.reflex_came_later(&reflex.name, "a").unwrap();
        }
        let views = views(&rules, &stores);
        assert_eq!((views[0].arms.shown, views[0].arms.shown_did), (1, 1));
        assert_eq!((views[1].arms.shown, views[1].arms.shown_did), (1, 0));
    }

    #[cfg(feature = "index-reflex")]
    #[test]
    fn the_index_reflex_is_built_in_until_the_config_brings_one() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let views = views(&[], &stores);
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].name, "index");
        assert!(index_is_built_in(&[]));
        assert!(index_is_built_in(&rules()[..1]));
        assert!(!index_is_built_in(&rules()));
    }
}
