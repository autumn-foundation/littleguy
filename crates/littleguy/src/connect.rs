//! The `connect` tool: the assistant finds what lies between several
//! things it knows (ADR 0049).
//!
//! `recall` finds the facts and episodes near one query. `connect` takes
//! two or more topics. Each topic finds its closest current fact or
//! episode, and the Muse engine of AletheiaDB lists what sits nearest to
//! the centroid of those seeds. So the assistant can ask what links two
//! threads of its memory, and learn from the novelty score that nothing
//! links them yet.
//!
//! A fact or an episode can hold what a page said, so the tool carries the
//! `untrusted_input` label, as `recall` does.

use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::{AgentError, ErrorKind, FnTool, Tool, ToolEffect};
use littleguy_stores::aletheia::{
    AletheiaStores, Connect, Connection, Found, Link, MAX_BRIDGES, MAX_TOPICS, MIN_TOPICS, Recall,
    Window,
};
use serde_json::{Value, json};

/// The bridges of one connect when the call names no limit.
pub const DEFAULT_LIMIT: usize = 5;

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The connect that `input` asks for, in the memory of `scope`.
///
/// # Errors
///
/// Returns a `Tool` error when `topics` is not a list of strings, or
/// `limit` is not a whole number from 1.
pub fn parse(input: &Value, scope: &MemoryScope) -> Result<Connect, AgentError> {
    let topics = input["topics"]
        .as_array()
        .ok_or_else(|| refuse("`topics` must be a list of the things to connect"))?
        .iter()
        .map(|topic| {
            topic
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| refuse("each topic must be a string"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let limit = match &input["limit"] {
        Value::Null => DEFAULT_LIMIT,
        value => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| refuse("`limit` must be a whole number from 1"))?,
    };
    Ok(Connect {
        scopes: Recall {
            facts: scope.clone(),
            episodes: MemoryScope::new(format!("{}:episodes", scope.as_str())),
            notes: MemoryScope::new(format!("{}:notes", scope.as_str())),
            plans: MemoryScope::new(format!("{}:plans", scope.as_str())),
            skills: MemoryScope::new(format!("{}:skills", scope.as_str())),
            research: MemoryScope::new(format!("{}:research", scope.as_str())),
            query: String::new(),
            limit: 1,
            kinds: Vec::new(),
            window: Window::Now,
            expand: false,
        },
        topics,
        limit,
    })
}

/// The reply for `found`.
#[must_use]
pub fn reply(found: &Connection) -> Value {
    let seeds: Vec<Value> = found
        .seeds
        .iter()
        .map(|seed| seed.as_ref().map_or(Value::Null, crate::recall::row))
        .collect();
    let bridges: Vec<Value> = found.bridges.iter().map(crate::recall::row).collect();
    let mut reply = json!({
        "seeds": seeds,
        "bridges": bridges,
        "coherence": round(found.coherence),
        "novelty": round(found.novelty),
    });
    // The paths of the entity graph (ADR `memory-is-an-entity-graph`). A
    // build without it shows none.
    if !found.paths.is_empty() {
        reply["paths"] = found.paths.iter().map(path).collect();
    }
    reply
}

/// One pair of topics and its outcome, as the reply shows it.
fn path(link: &Link) -> Value {
    let mut row = json!({"from": link.from, "to": link.to});
    match &link.found {
        Found::Path(steps) => {
            row["outcome"] = json!("path");
            row["steps"] = steps.iter().map(|step| json!(step.to_string())).collect();
        }
        Found::NoPath => row["outcome"] = json!("no_path"),
        Found::NoEntity => row["outcome"] = json!("no_entity"),
        Found::SameEntity(name) => {
            row["outcome"] = json!("same_entity");
            row["entity"] = json!(name);
        }
    }
    row
}

fn round(score: f32) -> f64 {
    (f64::from(score) * 1000.0).round() / 1000.0
}

/// The `connect` tool over `stores`, for the assistant of `owner`. Each
/// call runs `refresh` first, so the mirrors are level with `memory.db`.
#[must_use]
pub fn tool(
    stores: &Arc<AletheiaStores>,
    owner: &str,
    refresh: Option<Arc<dyn crate::mirror::Refresh>>,
) -> Arc<dyn Tool> {
    let stores = Arc::clone(stores);
    let scope = crate::recall::scope_of(owner);
    FnTool::new(
        "connect",
        "Find what links several things you know. Give two or more topics. Each topic finds its \
         closest current fact, episode, note, idea, goal, skill, script, finding or page, the seed, and the tool returns \
         what sits between the seeds in meaning. A high novelty means nothing you know links \
         them yet. `paths` gives the shortest chain of facts between each pair of topics, as \
         `a -relation-> b` steps (`a <-relation- b` when the fact reads the other way, \
         `a -same as-> b` for two names that the owner merged), or `no_path`, `no_entity` or \
         `same_entity`. Use it to join threads of your \
         memory, or before you file an idea. A fact \
         with \"undated\": true came from your old memory store: you learned it at or \
         before its \"at\" time.",
        json!({
            "type": "object",
            "properties": {
                "topics": {
                    "type": "array",
                    "items": {"type": "string"},
                    "minItems": MIN_TOPICS,
                    "maxItems": MAX_TOPICS,
                    "description": "The things to connect, each in your own words.",
                },
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_BRIDGES, "description": "The most bridges. Default 5."},
            },
            "required": ["topics"],
        }),
        move |input| {
            let stores = Arc::clone(&stores);
            let scope = scope.clone();
            let refresh = refresh.clone();
            async move {
                let connect = parse(&input, &scope)?;
                if let Some(refresh) = &refresh {
                    refresh.refresh().await;
                }
                let found = stores.connect(&connect).await?;
                Ok(reply(&found))
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};
    use littleguy_core::embed::HashingEmbedder;

    use super::*;

    fn scope() -> MemoryScope {
        crate::recall::scope_of("mark")
    }

    #[test]
    fn a_call_parses_with_its_defaults() {
        let connect = parse(&json!({"topics": ["tea", "rivers"]}), &scope()).unwrap();
        assert_eq!(connect.topics, vec!["tea", "rivers"]);
        assert_eq!(connect.limit, DEFAULT_LIMIT);
        assert_eq!(connect.scopes.facts.as_str(), "agent:assistant/mark");
        assert_eq!(
            connect.scopes.episodes.as_str(),
            "agent:assistant/mark:episodes"
        );
        let three = parse(&json!({"topics": ["a", "b"], "limit": 3}), &scope()).unwrap();
        assert_eq!(three.limit, 3);
    }

    /// ADR `memory-is-an-entity-graph`: the reply shows each pair of
    /// topics with its outcome, and a path as its steps.
    #[test]
    fn a_reply_shows_each_path_as_its_steps() {
        use littleguy_stores::aletheia::{Found, Link, Step};
        let found = Connection {
            seeds: vec![None, None, None],
            bridges: Vec::new(),
            coherence: 0.0,
            novelty: 1.0,
            paths: vec![
                Link {
                    from: String::from("zerg"),
                    to: String::from("AletheiaDB"),
                    found: Found::Path(vec![
                        Step {
                            from: String::from("zerg"),
                            relation: String::from("depends on"),
                            to: String::from("littleguy"),
                            forward: true,
                        },
                        Step {
                            from: String::from("littleguy"),
                            relation: String::from("runs on"),
                            to: String::from("AletheiaDB"),
                            forward: true,
                        },
                    ]),
                },
                Link {
                    from: String::from("zerg"),
                    to: String::from("tea"),
                    found: Found::NoPath,
                },
                Link {
                    from: String::from("zerg"),
                    to: String::from("qwxyz"),
                    found: Found::NoEntity,
                },
                Link {
                    from: String::from("Mark"),
                    to: String::from("the owner"),
                    found: Found::SameEntity(String::from("Mark")),
                },
            ],
        };
        assert_eq!(
            reply(&found)["paths"],
            json!([
                {
                    "from": "zerg",
                    "to": "AletheiaDB",
                    "outcome": "path",
                    "steps": ["zerg -depends on-> littleguy", "littleguy -runs on-> AletheiaDB"],
                },
                {"from": "zerg", "to": "tea", "outcome": "no_path"},
                {"from": "zerg", "to": "qwxyz", "outcome": "no_entity"},
                {"from": "Mark", "to": "the owner", "outcome": "same_entity", "entity": "Mark"},
            ])
        );
    }

    #[test]
    fn a_bad_call_is_refused() {
        for input in [
            json!({}),
            json!({"topics": "tea"}),
            json!({"topics": ["tea", 4]}),
            json!({"topics": ["a", "b"], "limit": 0}),
            json!({"topics": ["a", "b"], "limit": "five"}),
        ] {
            let error = parse(&input, &scope()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
        }
    }

    #[tokio::test]
    async fn the_tool_names_the_fact_between_two_topics() {
        let stores = Arc::new(
            AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
                .await
                .unwrap(),
        );
        for (n, text) in [
            "Mark drinks green tea every morning",
            "Mark runs along the river on Sundays",
            "Mark drinks green tea after running along the river",
        ]
        .into_iter()
        .enumerate()
        {
            stores
                .apply(
                    &scope(),
                    MemoryOp::Add {
                        block: "memory".into(),
                        text: text.into(),
                    },
                    &EditKey::new(format!("k{n}")),
                )
                .await
                .unwrap();
        }
        let tool = tool(&stores, "mark", None);
        assert_eq!(tool.name(), "connect");
        let connect = parse(
            &json!({"topics": ["green tea every morning", "runs along the river"], "limit": 1}),
            &scope(),
        )
        .unwrap();
        let answer = reply(&stores.connect(&connect).await.unwrap());
        assert_eq!(
            answer["seeds"][0]["text"],
            json!("Mark drinks green tea every morning")
        );
        assert_eq!(
            answer["bridges"][0]["text"],
            json!("Mark drinks green tea after running along the river")
        );
        assert_eq!(answer["bridges"].as_array().unwrap().len(), 1);
        assert!(answer["coherence"].is_f64());
        assert!(answer["novelty"].is_f64());
    }
}
