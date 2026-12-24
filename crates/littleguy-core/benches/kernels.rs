//! Instruction counts of the core kernels under callgrind (ADR
//! `profile-under-valgrind`): the hashing embedder that ranks memory with
//! no model, and the config parse that each start and reload runs.
//!
//! Run them with `cargo xtask profile bench`.
#![expect(
    missing_docs,
    reason = "the gungraun macros generate undocumented modules"
)]
#![cfg_attr(
    target_os = "linux",
    expect(
        clippy::significant_drop_tightening,
        reason = "the gungraun macros on Linux hold a profiling lock to the end"
    )
)]

use std::fmt::Write as _;
use std::hint::black_box;

use gungraun::prelude::*;
use littleguy_core::Config;
use littleguy_core::embed::{HashingEmbedder, cosine};

/// A recall query, as the model writes one.
const QUERY: &str = "what did Dana say about the Lisbon trip budget?";

/// An episode of `sentences` sentences, as the episode log stores one.
fn episode(sentences: usize) -> String {
    let mut text = String::new();
    for n in 0..sentences {
        let _ = write!(
            text,
            "Turn {n}: the owner asked about the Lisbon trip, and the assistant \
             checked the budget, the flights and the hotel. "
        );
    }
    text
}

#[library_benchmark]
#[bench::query(QUERY.to_owned())]
#[bench::episode_40(episode(40))]
fn hashing_vector(text: String) -> Vec<f32> {
    black_box(HashingEmbedder::default().vector(black_box(&text)))
}

/// Two vectors of the default embedder.
fn two_vectors() -> (Vec<f32>, Vec<f32>) {
    let embedder = HashingEmbedder::default();
    (embedder.vector(QUERY), embedder.vector(&episode(40)))
}

#[library_benchmark]
#[bench::hashing(setup = two_vectors)]
fn cosine_of(vectors: (Vec<f32>, Vec<f32>)) -> f32 {
    black_box(cosine(black_box(&vectors.0), black_box(&vectors.1)))
}

/// The example config of the repository, which sets most sections.
fn example_config() -> String {
    include_str!("../../../lg.toml.example").to_owned()
}

#[library_benchmark]
#[bench::example(example_config())]
fn config_parse(text: String) -> bool {
    black_box(Config::parse(black_box(&text)).is_ok())
}

library_benchmark_group!(
    name = kernels,
    benchmarks = [hashing_vector, cosine_of, config_parse]
);

main!(library_benchmark_groups = kernels);
