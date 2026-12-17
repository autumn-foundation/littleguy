//! The route kernel of a project tool (ADR
//! `a-project-runs-on-its-own-sprite`).
//!
//! A project with `sprite = true` keeps its work tree on a project Sprite
//! that zerg holds. Each call of a project tool names its project, and
//! [`route`] picks where the call runs: on the project Sprite of that
//! project, in the local checkout on the Sprite of the agent, or nowhere.
//!
//! `formal/verus/src/project_sprite.rs` proves that a call reaches only the
//! project Sprite of the project that it names, and only when that project
//! has `sprite = true`. It also proves that a project write of a run that
//! no person watches never runs in a project whose `unattended` is off.
//! Each body between the mirror markers matches the proof. `verus_mirror`
//! fails when they drift.

/// Where one call of a project tool runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// On the project Sprite of the project at this place of the list.
    Sprite(usize),
    /// In the local checkout, on the Sprite of the agent.
    Local,
    /// Nowhere: the call is refused.
    Refuse,
}

/// The route of one call of a project tool.
///
/// - `sprites`: for each project of the config, in order, whether it has
///   `sprite = true`.
/// - `on`: for each project, in the same order, whether it has
///   `unattended = true`.
/// - `named`: the place in the list of the project that the call names.
/// - `attended`: whether a person watches the run of the call.
/// - `writes`: whether the tool is a project write, such as an edit, a
///   run or a restore.
/// - `sprite_only`: whether the tool exists only on a project Sprite, such
///   as `run_code` with `project` or a checkpoint.
#[must_use]
pub const fn route(
    sprites: &[bool],
    on: &[bool],
    named: usize,
    attended: bool,
    writes: bool,
    sprite_only: bool,
) -> Route {
    // mirror-begin route
    if named >= sprites.len() || named >= on.len() || (!attended && writes && !on[named]) {
        Route::Refuse
    } else if sprites[named] {
        Route::Sprite(named)
    } else if sprite_only {
        Route::Refuse
    } else {
        Route::Local
    }
    // mirror-end route
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_project_sprite_takes_the_calls_of_its_own_project() {
        let sprites = [false, true];
        let on = [false, false];
        assert_eq!(route(&sprites, &on, 1, true, true, true), Route::Sprite(1));
        assert_eq!(
            route(&sprites, &on, 1, true, false, false),
            Route::Sprite(1)
        );
        assert_eq!(route(&sprites, &on, 0, true, true, false), Route::Local);
    }

    #[test]
    fn a_tool_of_the_project_sprite_needs_one() {
        assert_eq!(route(&[false], &[true], 0, true, true, true), Route::Refuse);
        assert_eq!(
            route(&[false], &[true], 0, false, true, true),
            Route::Refuse
        );
    }

    #[test]
    fn an_unwatched_write_needs_the_switch_of_its_project() {
        let sprites = [true, false];
        assert_eq!(
            route(&sprites, &[false, false], 0, false, true, false),
            Route::Refuse
        );
        assert_eq!(
            route(&sprites, &[false, false], 1, false, true, false),
            Route::Refuse
        );
        assert_eq!(
            route(&sprites, &[true, false], 0, false, true, true),
            Route::Sprite(0)
        );
        // A read needs no switch.
        assert_eq!(
            route(&sprites, &[false, false], 0, false, false, false),
            Route::Sprite(0)
        );
        assert_eq!(
            route(&sprites, &[false, false], 1, false, false, false),
            Route::Local
        );
    }

    #[test]
    fn a_project_that_is_not_listed_goes_nowhere() {
        assert_eq!(
            route(&[true], &[true], 1, true, false, false),
            Route::Refuse
        );
        assert_eq!(
            route(&[true, true], &[true], 1, true, false, false),
            Route::Refuse
        );
        assert_eq!(route(&[], &[], 0, true, false, false), Route::Refuse);
    }

    proptest! {
        #[test]
        fn a_call_reaches_only_the_sprite_of_its_own_project(
            sprites in proptest::collection::vec(any::<bool>(), 0..6),
            on in proptest::collection::vec(any::<bool>(), 0..6),
            named in 0usize..8,
            attended in any::<bool>(),
            writes in any::<bool>(),
            sprite_only in any::<bool>(),
        ) {
            let r = route(&sprites, &on, named, attended, writes, sprite_only);
            if let Route::Sprite(place) = r {
                prop_assert_eq!(place, named);
                prop_assert!(sprites[place]);
            }
            if !attended && writes && on.get(named) == Some(&false) {
                prop_assert_eq!(r, Route::Refuse);
            }
            if r == Route::Local {
                prop_assert!(!sprite_only);
                prop_assert_eq!(sprites.get(named), Some(&false));
            }
        }
    }
}
