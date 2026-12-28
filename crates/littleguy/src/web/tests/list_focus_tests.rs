//! The focus on the lists of the workspace page. A click on a list link
//! swaps the whole view, and the link with it. htmx then gives the focus to
//! the new element with the id of the old one. A link with no id loses the
//! focus, and the keyboard starts again at the top of the page.

use super::*;

/// Each list link of `tab` has an id of its own, and keeps it when any
/// link of the list opens.
async fn links_keep_their_ids(rig: &Rig, tab: &str) {
    let list = "#plan-view nav.files a";
    let page = rig
        .client
        .get(&format!("/workspace?tab={tab}"))
        .send()
        .await;
    page.assert_status(200);
    let ids = page.selector_attr(list, "id");
    assert!(ids.len() >= 2, "{tab} lists only {} links", ids.len());
    let known: std::collections::BTreeSet<&String> = ids.iter().flatten().collect();
    assert_eq!(known.len(), ids.len(), "{tab} has a link with no own id");
    for href in page.selector_attr(list, "href").into_iter().flatten() {
        let opened = rig.client.get(&href).send().await;
        assert_eq!(opened.selector_attr(list, "id"), ids, "{href}");
    }
}

/// Has the assistant of `rig` make each call of `calls`.
#[cfg(any(feature = "plans", feature = "notes", feature = "scripts"))]
async fn made(rig: &Rig, calls: &[&str]) {
    for (index, call) in calls.iter().enumerate() {
        let answer = rig
            .handle
            .ask(Request::Chat {
                message_id: format!("f-{index}"),
                text: format!("use {call}"),
            })
            .await
            .unwrap();
        assert_eq!(reply_text(&answer), "saved");
    }
}

#[cfg(feature = "plans")]
#[tokio::test(flavor = "multi_thread")]
async fn the_goal_and_idea_links_keep_the_focus() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    made(
        &rig,
        &[
            r#"plan {"action": "add_idea", "title": "Docs links", "body": "They rot."}"#,
            r#"plan {"action": "add_idea", "title": "Tea timer", "body": "It burns."}"#,
            r#"plan {"action": "propose_goal", "title": "Fix links", "why": "Dead ends."}"#,
            r#"plan {"action": "propose_goal", "title": "Brew tea", "why": "It is cold."}"#,
        ],
    )
    .await;
    links_keep_their_ids(&rig, "goals").await;
    links_keep_their_ids(&rig, "ideas").await;
}

#[cfg(feature = "notes")]
#[tokio::test(flavor = "multi_thread")]
async fn the_note_links_keep_the_focus() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    made(
        &rig,
        &[
            r#"note {"action": "write", "name": "tea", "text": "Green."}"#,
            r#"note {"action": "write", "name": "coffee", "text": "Black."}"#,
        ],
    )
    .await;
    links_keep_their_ids(&rig, "notes").await;
}

#[cfg(feature = "skills")]
#[tokio::test(flavor = "multi_thread")]
async fn the_skill_links_keep_the_focus() {
    let rig = rig_on(&config(true), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    let shelf = rig.marker.parent().unwrap().join("skills");
    for name in ["a", "b"] {
        std::fs::create_dir_all(shelf.join(name)).unwrap();
        std::fs::write(shelf.join(name).join("SKILL.md"), "no front matter").unwrap();
    }
    links_keep_their_ids(&rig, "skills").await;
}

#[cfg(feature = "scripts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_script_links_keep_the_focus() {
    let (rig, _folder) = scripts_rig().await;
    sign_in(&rig).await;
    made(
        &rig,
        &[
            r#"propose_script {"name": "walk-repo", "purpose": "Serve a test.", "runtime": "sh", "description": "Walk it.", "code": "echo hi\n", "usage": {"args": [], "exits": [{"code": 0, "meaning": "printed"}]}}"#,
            r#"propose_script {"name": "count-tea", "purpose": "Serve a test.", "runtime": "sh", "description": "Count the cups.", "code": "echo 3\n", "usage": {"args": [], "exits": [{"code": 0, "meaning": "printed"}]}}"#,
        ],
    )
    .await;
    links_keep_their_ids(&rig, "scripts").await;
}
