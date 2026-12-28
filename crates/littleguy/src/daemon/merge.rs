//! The owner's merges of the entity graph (ADR
//! `memory-is-an-entity-graph`): two names of one thing join, and an
//! unmerge undoes it. No tool of the assistant can ask for either.

use super::Daemon;
use crate::protocol::{Request, Response};

impl Daemon {
    /// Runs one `memory_merge` or `memory_unmerge` of the owner.
    #[cfg_attr(
        not(feature = "entity-graph"),
        expect(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            reason = "only the entity graph build awaits the store"
        )
    )]
    pub(super) async fn merge_request(&mut self, request: Request) -> Response {
        #[cfg(feature = "entity-graph")]
        {
            let stores = match self.memory_stores() {
                Ok(Some(crate::memory::Stores::Aletheia(stores, _))) => stores,
                Ok(None) if self.kit.memory_down.is_some() => {
                    return self.no_memory(String::new());
                }
                Ok(_) => {
                    return Response::Off {
                        message: String::from(
                            "the entity graph needs the memory: turn on [memory] and its store",
                        ),
                    };
                }
                Err(error) => {
                    return Response::Error {
                        message: error.to_string(),
                    };
                }
            };
            let scope = crate::memory::assistant_scope(self.kit.config.owner.as_str());
            let done = match request {
                Request::MemoryMerge { a, b } => stores
                    .merge_entities(&scope, &a, &b)
                    .await
                    .map(|()| format!("{a:?} and {b:?} are one entity now")),
                Request::MemoryUnmerge { name } => {
                    stores.unmerge_entity(&scope, &name).await.map(|ended| {
                        let merges = if ended == 1 { "merge" } else { "merges" };
                        format!("{name:?}: {ended} {merges} ended")
                    })
                }
                _ => {
                    return Response::Error {
                        message: String::from("not a merge"),
                    };
                }
            };
            match done {
                Ok(text) => Response::MemoryMerged { text },
                Err(error) => Response::Error {
                    message: error.message().to_owned(),
                },
            }
        }
        #[cfg(not(feature = "entity-graph"))]
        {
            let _ = (self, request);
            Response::Error {
                message: crate::features::missing("a merge of entities", "entity-graph"),
            }
        }
    }
}
