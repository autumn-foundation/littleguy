//! The reflexes of the owner (ADR `a-reflex-answers-a-move`): what each one
//! does, whether it changes anything, and its switch.

use anyhow::Result;
use littleguy_core::reflex_verdict::{Switch, verdict};
use littleguy_stores::SqliteStores;

use crate::protocol::{ReflexView, Response};

/// A reflex that comes with the build, in words for the owner.
struct BuiltIn {
    name: &'static str,
    version: u32,
    /// Goes on after "when".
    when: &'static str,
    then: &'static str,
    expect: &'static str,
}

/// The reflexes of the build, by name.
const BUILT_IN: &[BuiltIn] = &[
    #[cfg(feature = "index-reflex")]
    BuiltIn {
        name: crate::reflexes::measure::NAME,
        version: crate::reflexes::measure::VERSION,
        when: "a script of a project searches the code for a name",
        then: "the result also gets what the shared index knows about that name",
        expect: "the assistant does not search for a name again in that task",
    },
];

/// Each reflex with its switch and its numbers in `stores`.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn list(stores: Option<&SqliteStores>) -> Result<Response> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let reflexes = BUILT_IN
        .iter()
        .map(|built| {
            let standing = match stores {
                Some(stores) => stores.reflex_standing(built.name, built.version, now_ms)?,
                None => littleguy_stores::reflex_log::Standing::default(),
            };
            Ok(ReflexView {
                name: built.name.to_owned(),
                when: built.when.to_owned(),
                then: built.then.to_owned(),
                expect: built.expect.to_owned(),
                switch: standing.switch,
                verdict: verdict(standing.arms),
                arms: standing.arms,
                young: standing.young,
                chars: standing.chars,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Response::Reflexes { reflexes })
}

/// Turns the switch of the reflex `name` to `switch`.
///
/// # Errors
///
/// Returns an error when the store cannot write.
pub(super) fn set(stores: &SqliteStores, name: &str, switch: Switch) -> Result<Response> {
    if !BUILT_IN.iter().any(|built| built.name == name) {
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

    #[test]
    fn an_unknown_reflex_has_no_switch() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let answer = set(&stores, "gone", Switch::Off).unwrap();
        assert!(matches!(answer, Response::Error { message } if message.contains("`gone`")));
    }

    #[cfg(feature = "index-reflex")]
    #[test]
    fn the_list_shows_the_switch_of_the_owner() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for switch in [Switch::Off, Switch::Kept, Switch::On] {
            let answer = set(&stores, "index", switch).unwrap();
            assert!(matches!(answer, Response::Noted { .. }));
            let Response::Reflexes { reflexes } = list(Some(&stores)).unwrap() else {
                panic!("no list");
            };
            assert_eq!(reflexes.len(), 1);
            assert_eq!(reflexes[0].switch, switch);
        }
    }
}
