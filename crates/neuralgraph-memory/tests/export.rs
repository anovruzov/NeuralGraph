//! Memory export: sections picked by kind (plus the knowledge graph), Markdown and JSON, and the /api/export routes.

mod common;

use axum::body::Body;
use axum::http::Request;
use common::make_memory;
use http_body_util::BodyExt;
use neuralgraph_memory::export::{available, export, parse_sections, ExportOptions, Format};
use neuralgraph_memory::server::{create_app, ServerOptions};
use neuralgraph_memory::service::{ChatMemory, ChatMemoryConfig};
use neuralgraph_memory::store::ChatMemoryStore;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

const NOW: &str = "2026-11-29T12:00:00+00:00";

fn seed(store: &ChatMemoryStore) {
    let add = |text: &str, kind: &str, importance: f64, observed: &str| {
        let m = make_memory(text, "user", "c1", observed, None, kind, importance);
        store.insert_memory(&m, &[], &[]).unwrap();
    };
    add("Prefers dark mode in every editor.", "preference", 0.5, "2026-10-01T09:00:00+00:00");
    add("Drinks oat milk,\n  never dairy.", "preference", 0.9, "2026-09-01T09:00:00+00:00");
    add("Lives in Baku.", "identity", 0.8, "2026-08-01T09:00:00+00:00");
    add("Ran a half marathon.", "event", 0.6, "2026-07-01T09:00:00+00:00");
    add("Something odd.", "mystery_kind", 0.4, "2026-06-01T09:00:00+00:00");
    let mut old =
        make_memory("Prefers light mode.", "user", "c1", "2025-01-01T00:00:00+00:00", None, "preference", 1.0);
    old.status = "superseded".into();
    store.insert_memory(&old, &[], &[]).unwrap();

    store.upsert_entity("person:nurman", "Nurman", "person", None, 5, &[]).unwrap();
    store.upsert_entity("place:baku", "Baku", "place", None, 2, &[]).unwrap();
    store.upsert_relation("person:nurman", "lives_in", "place:baku", 0.9, "c1", None, None, None).unwrap();
}

fn store() -> (tempfile::TempDir, ChatMemoryStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = ChatMemoryStore::open(dir.path().join("x.db").to_str().unwrap()).unwrap();
    seed(&s);
    (dir, s)
}

#[test]
fn markdown_has_only_the_chosen_sections_in_fixed_order() {
    let (_d, s) = store();
    let opts = ExportOptions {
        sections: Some(parse_sections("preference, identity,preference").unwrap()),
        ..Default::default()
    };
    let x = export(&s, &opts, NOW).unwrap();
    assert_eq!(x.filename, "neuralgraph-memory-2026-11-29.md");
    assert_eq!(x.mime, "text/markdown");
    assert_eq!(
        x.counts.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>(),
        [("identity", 1), ("preference", 2)]
    );
    let want = "# NeuralGraph memory export\n\n\
                Exported 2026-11-29 · 3 items in 2 sections.\n\n\
                ## About me\n\n\
                - Lives in Baku. (2026-08-01)\n\n\
                ## Preferences\n\n\
                - Drinks oat milk, never dairy. (2026-09-01)\n\
                - Prefers dark mode in every editor. (2026-10-01)\n";
    assert_eq!(x.content, want, "most important first, one line each, superseded memories left out");
    assert!(!x.content.contains("Ran a half marathon"), "an unchosen section is not exported");
}

#[test]
fn dates_can_be_left_out_and_empty_sections_say_so() {
    let (_d, s) = store();
    let opts =
        ExportOptions { sections: Some(vec!["task".into(), "event".into()]), dates: false, ..Default::default() };
    let x = export(&s, &opts, NOW).unwrap();
    assert!(x.content.contains("## Events and history\n\n- Ran a half marathon.\n"), "{}", x.content);
    assert!(x.content.contains("## Tasks\n\n_Nothing here yet._\n"), "{}", x.content);
}

#[test]
fn unknown_kinds_land_in_other_and_the_graph_lists_relations() {
    let (_d, s) = store();
    let opts = ExportOptions { sections: Some(vec!["other".into(), "graph".into()]), ..Default::default() };
    let x = export(&s, &opts, NOW).unwrap();
    assert!(x.content.contains("## Other\n\n- Something odd. (2026-06-01)\n"), "{}", x.content);
    assert!(
        x.content.contains("## Knowledge graph\n\n- **Nurman** (person): lives in Baku\n- **Baku** (place)\n"),
        "{}",
        x.content
    );
}

#[test]
fn json_carries_sections_memories_and_entities() {
    let (_d, s) = store();
    let opts = ExportOptions { format: Format::Json, ..Default::default() };
    let x = export(&s, &opts, NOW).unwrap();
    assert_eq!((x.filename.as_str(), x.mime), ("neuralgraph-memory-2026-11-29.json", "application/json"));
    let v: Value = serde_json::from_str(&x.content).unwrap();
    assert_eq!(v["format"], "neuralgraph-memory-export");
    let secs = v["sections"].as_array().unwrap();
    assert_eq!(secs.len(), 10, "no sections chosen = every section");
    let prefs = secs.iter().find(|s| s["key"] == "preference").unwrap();
    let texts: Vec<&str> = prefs["memories"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert_eq!(
        texts,
        ["Drinks oat milk,\n  never dairy.", "Prefers dark mode in every editor."],
        "JSON keeps the text as stored"
    );
    let graph = secs.iter().find(|s| s["key"] == "graph").unwrap();
    assert_eq!(graph["entities"][0]["relations"][0]["object"], "Baku");
    assert_eq!(x.counts.values().sum::<usize>(), 7);
}

#[test]
fn unknown_sections_are_refused_and_counts_cover_every_section() {
    let err = parse_sections("preference,hobbies").unwrap_err().to_string();
    assert!(err.contains("\"hobbies\"") && err.contains("identity"), "{err}");
    let (_d, s) = store();
    let a = available(&s).unwrap();
    let count = |k: &str| a["sections"].as_array().unwrap().iter().find(|x| x["key"] == k).unwrap()["count"].clone();
    assert_eq!(
        (count("preference"), count("other"), count("graph"), count("task")),
        (2.into(), 1.into(), 2.into(), 0.into())
    );
}

async fn get(app: &axum::Router, path: &str, method: &str) -> (u16, Value) {
    let req = Request::builder().method(method).uri(path).header("Host", "127.0.0.1:8765").body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn export_routes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("x.db").to_str().unwrap().to_string();
    {
        let s = ChatMemoryStore::open(&db).unwrap();
        seed(&s);
        s.close();
    }
    let cm = Arc::new(ChatMemory::open(&db, None, ChatMemoryConfig::default()).unwrap());
    let app = create_app(cm, ServerOptions { allowed_hosts: Some(vec!["127.0.0.1".into()]), ..Default::default() });

    let (st, v) = get(&app, "/api/export?sections=identity&format=md&dates=0", "GET").await;
    assert_eq!(st, 200);
    assert!(v["content"].as_str().unwrap().ends_with("## About me\n\n- Lives in Baku.\n"), "{v}");
    assert_eq!(
        (v["total"].clone(), v["filename"].clone()),
        (1.into(), Value::from(format!("neuralgraph-memory-{}.md", &neuralgraph_memory::models::now_iso()[..10])))
    );

    let (st, v) = get(&app, "/api/export?format=json", "GET").await;
    assert_eq!((st, v["mime"].as_str()), (200, Some("application/json")));

    assert_eq!(get(&app, "/api/export?sections=hobbies", "GET").await.0, 400);
    assert_eq!(get(&app, "/api/export?format=pdf", "GET").await.0, 400);
    assert_eq!(get(&app, "/api/export", "POST").await.0, 405);

    let (st, v) = get(&app, "/api/export/sections", "GET").await;
    assert_eq!((st, v["sections"].as_array().map(Vec::len)), (200, Some(10)));
}
