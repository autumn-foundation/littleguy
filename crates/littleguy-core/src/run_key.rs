//! The run kernel of a memory edit key: which run wrote a fact.
//!
//! The engine keys the memory edit of a tool call `<run>:<step>:<call>`.
//! The step is a decimal number. The episode of the run has the run id as
//! its id. So the store links a fact to the episode of the run that wrote
//! it.
//!
//! A run id can hold `:`, so the kernel reads the key from the right: the
//! call is after the last `:`, and the step is between the two last `:`.
//! A key of another shape names no run.
//!
//! `formal/verus/src/run_key.rs` proves that the kernel finds the run of
//! each key of that shape, and only of that shape. Each body between the
//! mirror markers matches the proof. The link to the right episode also
//! needs two engine facts that the proof does not cover. A call id holds
//! no `:`. A run id ends in `:s<n>` or `:d<n>`. A call id with `:` then
//! names no run, or a run id with no episode, so its fact gets no edge.
//!
//! The kernel recurses once for each byte that it reads. [`run_of`] reads
//! no key longer than [`MAX_KEY`], so the stack stays small.

/// The longest key that [`run_of`] reads, in bytes. A real key is a run
/// id, a step and a call id: well below this.
pub const MAX_KEY: usize = 1_024;

/// The place of the last `:` in `p` before `end`, or `p.len()` when there
/// is none. `end` is at most `p.len()`.
const fn colon_before(p: &[u8], end: usize) -> usize {
    // mirror-begin colon_before
    if end == 0 {
        p.len()
    } else if p[end - 1] == 58 {
        end - 1
    } else {
        colon_before(p, end - 1)
    }
    // mirror-end colon_before
}

/// Whether each byte of `p` from `from` to `to` is a decimal digit. `to` is
/// at most `p.len()`.
const fn all_digits(p: &[u8], from: usize, to: usize) -> bool {
    // mirror-begin all_digits
    from >= to || (48 <= p[from] && p[from] <= 57 && all_digits(p, from + 1, to))
    // mirror-end all_digits
}

/// The run length of `p` when its last `:` is at `call` and the `:`
/// before it is at `step`. A missing `:` is at `p.len()`.
const fn run_at(p: &[u8], call: usize, step: usize) -> usize {
    // mirror-begin run_at
    if call >= p.len()
        || call + 1 == p.len()
        || step >= call
        || step == 0
        || step + 1 == call
        || !all_digits(p, step + 1, call)
    {
        0
    } else {
        step
    }
    // mirror-end run_at
}

/// The length of the run id at the start of the key `p`, or 0 when `p` is
/// not a tool call key.
#[must_use]
pub const fn run_len_bytes(p: &[u8]) -> usize {
    // mirror-begin run_len_bytes
    let call = colon_before(p, p.len());
    run_at(p, call, colon_before(p, call))
    // mirror-end run_len_bytes
}

/// The run id of the tool call key `key`, or `None` for a key of another
/// shape or a key longer than [`MAX_KEY`].
#[must_use]
pub fn run_of(key: &str) -> Option<&str> {
    if key.len() > MAX_KEY {
        return None;
    }
    match run_len_bytes(key.as_bytes()) {
        0 => None,
        // The run ends at a `:`, so the cut is on a character boundary.
        n => key.get(..n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_tool_call_key_names_its_run() {
        assert_eq!(run_of("r:3:c"), Some("r"));
        assert_eq!(run_of("inc-7:s2:0:toolu_01"), Some("inc-7:s2"));
        assert_eq!(run_of("42:s1:12:call_x"), Some("42:s1"));
    }

    #[test]
    fn a_key_of_another_shape_names_no_run() {
        for key in [
            "",
            "k1",
            ":",
            "::",
            "r:3:",
            ":3:c",
            "r::c",
            "r:x:c",
            "r:3",
            "episode:r",
            "lesson:inc:s2:add",
            "lesson:5f0c2a1e-7d3b-4c8e-9a6f-1b2c3d4e5f60:s2:add",
            "lesson:5f0c2a1e-7d3b-4c8e-9a6f-1b2c3d4e5f60:s2:evict:00ff00ff00ff00ff",
            "consolidate:5f0c2a1e-7d3b-4c8e-9a6f-1b2c3d4e5f60:00ff00ff00ff00ff",
            "episode:5f0c2a1e-7d3b-4c8e-9a6f-1b2c3d4e5f60:s2",
            "reset:9b1d",
        ] {
            assert_eq!(run_of(key), None, "{key:?}");
        }
    }

    #[test]
    fn a_call_id_with_a_colon_names_no_run_it_did_not_write() {
        // The step is read between the two last colons, so "b" is no step.
        assert_eq!(run_of("r:3:a:b"), None);
        // A digit segment in the call id gives a run id that has no episode.
        assert_eq!(run_of("r:3:a:4:b"), Some("r:3:a"));
        // An erase key of a call id of digits names a run that is no
        // episode: it starts with `erase`.
        assert_eq!(
            run_of("erase:5f0c2a1e:s1:3:7:00ff00ff00ff00ff"),
            Some("erase:5f0c2a1e:s1:3"),
        );
    }

    #[test]
    fn a_key_over_the_bound_names_no_run() {
        let run = "r".repeat(MAX_KEY);
        assert_eq!(run_of(&format!("{run}:1:c")), None);
        let run = "r".repeat(MAX_KEY - 4);
        assert_eq!(run_of(&format!("{run}:1:c")), Some(run.as_str()));
    }

    #[test]
    fn a_key_of_wide_characters_cuts_at_its_colon() {
        assert_eq!(run_of("é:s1:0:ç"), Some("é:s1"));
    }

    /// The plain reading of a tool call key.
    fn model(key: &str) -> Option<&str> {
        let mut parts = key.rsplitn(3, ':');
        let call = parts.next()?;
        let step = parts.next()?;
        let run = parts.next()?;
        let ok = !run.is_empty()
            && !step.is_empty()
            && step.bytes().all(|b| b.is_ascii_digit())
            && !call.is_empty();
        ok.then_some(run)
    }

    proptest! {
        #[test]
        fn each_tool_call_key_gives_back_its_run(
            run in "[0-9a-f-]{8,36}:[sd][0-9]{1,3}",
            step in 0_u32..10_000,
            call in "[A-Za-z0-9_-]{1,12}",
        ) {
            let key = format!("{run}:{step}:{call}");
            prop_assert_eq!(run_of(&key), Some(run.as_str()));
        }

        #[test]
        fn the_kernel_is_the_plain_reading(key in "[a-z0-9:é]{0,16}") {
            prop_assert_eq!(run_of(&key), model(&key));
        }

        #[test]
        fn a_run_is_a_prefix_followed_by_a_colon(key in "[a-z0-9:]{0,12}") {
            if let Some(run) = run_of(&key) {
                prop_assert!(!run.is_empty());
                prop_assert!(key.starts_with(run));
                prop_assert_eq!(key.as_bytes()[run.len()], b':');
            }
        }
    }
}
