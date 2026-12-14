use proptest::prelude::*;

use super::*;

const SECRET: Node = Node {
    reads_secret: true,
    sends_out: false,
    runs_code: false,
};
const SEND: Node = Node {
    reads_secret: false,
    sends_out: true,
    runs_code: false,
};
const RUN: Node = Node {
    reads_secret: false,
    sends_out: false,
    runs_code: true,
};
const PLAIN: Node = Node {
    reads_secret: false,
    sends_out: false,
    runs_code: false,
};

#[test]
fn a_secret_read_then_a_send_out_is_a_chain() {
    assert_eq!(chains(&[SECRET, SEND], 50), [vec![0, 1]]);
    assert_eq!(link(SECRET, SEND), ("reads_secret", "sends_out"));
}

#[test]
fn a_download_then_a_run_is_a_chain() {
    assert_eq!(chains(&[RUN, SEND], 50), [vec![1, 0]]);
    assert_eq!(link(SEND, RUN), ("sends_out", "runs_code"));
}

#[test]
fn a_path_of_three_goes_through_a_send_out() {
    // A secret goes out, and the download runs: secret, send, run.
    let found = chains(&[SECRET, SEND, RUN], 50);
    assert!(found.contains(&vec![0, 1, 2]));
    assert!(found.contains(&vec![0, 1]));
    assert!(found.contains(&vec![0, 2]));
    assert!(found.contains(&vec![1, 2]));
}

#[test]
fn a_library_with_no_source_or_no_sink_has_no_chain() {
    assert_eq!(
        chains(&[SECRET, SECRET, PLAIN], 50),
        Vec::<Vec<usize>>::new()
    );
    assert_eq!(chains(&[RUN, RUN, PLAIN], 50), Vec::<Vec<usize>>::new());
    // One item alone is the vet's to judge, not the chain check's.
    let both = Node {
        reads_secret: true,
        sends_out: true,
        runs_code: true,
    };
    assert_eq!(chains(&[both], 50), Vec::<Vec<usize>>::new());
}

#[test]
fn the_list_stops_at_its_cap() {
    let nodes = [SECRET, SEND, RUN, SEND, RUN];
    assert_eq!(chains(&nodes, 3).len(), 3);
}

fn node() -> impl Strategy<Value = Node> {
    (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
        |(reads_secret, sends_out, runs_code)| Node {
            reads_secret,
            sends_out,
            runs_code,
        },
    )
}

proptest! {
    /// Each listed path has different nodes, each feeds the next, it
    /// starts at a source and ends at a sink.
    #[test]
    fn each_listed_path_is_a_chain(nodes in prop::collection::vec(node(), 0..6)) {
        for path in chains(&nodes, usize::MAX) {
            prop_assert!(path.len() == 2 || path.len() == 3);
            let mut seen = path.clone();
            seen.sort_unstable();
            seen.dedup();
            prop_assert_eq!(seen.len(), path.len());
            for step in path.windows(2) {
                prop_assert!(node_feeds(nodes[step[0]], nodes[step[1]]));
            }
            let first = nodes[path[0]];
            let last = nodes[path[path.len() - 1]];
            prop_assert!(first.reads_secret || first.sends_out);
            prop_assert!(last.sends_out || last.runs_code);
        }
    }

    /// No chain of two is missed.
    #[test]
    fn every_pair_that_feeds_is_listed(nodes in prop::collection::vec(node(), 0..6)) {
        let found = chains(&nodes, usize::MAX);
        for a in 0..nodes.len() {
            for b in 0..nodes.len() {
                if a != b && node_feeds(nodes[a], nodes[b]) {
                    prop_assert!(found.contains(&vec![a, b]));
                }
            }
        }
    }
}
