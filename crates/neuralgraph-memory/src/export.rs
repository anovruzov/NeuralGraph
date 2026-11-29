//! Memory export: the active memories, grouped into the sections a person picks, as Markdown (to read, or to paste
//! into another assistant) or JSON (to keep or move). Sections follow the memory kinds, plus the knowledge graph.

use std::collections::HashMap;

use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::error::{MemoryError, Result};
use crate::models::{Memory, MEMORY_KINDS};
use crate::store::{ChatMemoryStore, MemoryQuery};

/// One section of an export: a key the API takes, a heading and one line about what is in it.
pub struct Section {
    pub key: &'static str,
    pub title: &'static str,
    pub about: &'static str,
}

/// The knowledge-graph section's key; every other key is a memory kind.
pub const GRAPH: &str = "graph";

/// Every section, in the order an export lists them.
pub const SECTIONS: [Section; 10] = [
    Section { key: "identity", title: "About me", about: "Name, roles, background and where you are" },
    Section { key: "preference", title: "Preferences", about: "Likes, dislikes, habits and how you like things done" },
    Section {
        key: "relationship",
        title: "People and relationships",
        about: "Family, friends, colleagues and how you know them",
    },
    Section { key: "fact", title: "Facts", about: "Things that are true about you, your work and your world" },
    Section { key: "event", title: "Events and history", about: "What happened, and when" },
    Section { key: "plan", title: "Plans and goals", about: "What you mean to do" },
    Section { key: "task", title: "Tasks", about: "Open to-dos" },
    Section { key: "opinion", title: "Opinions", about: "Views you have shared" },
    Section { key: "other", title: "Other", about: "Memories that fit no section above" },
    Section { key: GRAPH, title: "Knowledge graph", about: "People, places and things, and how they connect" },
];

/// Entities the knowledge-graph section lists at most.
pub const GRAPH_LIMIT: i64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Markdown,
    Json,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "md" | "markdown" => Some(Format::Markdown),
            "json" => Some(Format::Json),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    /// Section keys, any order; `None` = every section.
    pub sections: Option<Vec<String>>,
    pub format: Format,
    /// Add each memory's date in Markdown (JSON always carries dates).
    pub dates: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions { sections: None, format: Format::Markdown, dates: true }
    }
}

#[derive(Clone, Debug)]
pub struct Export {
    pub filename: String,
    pub mime: &'static str,
    pub content: String,
    /// Items per chosen section, in export order.
    pub counts: IndexMap<String, usize>,
}

impl Export {
    pub fn to_value(&self) -> Value {
        json!({
            "filename": self.filename, "mime": self.mime, "content": self.content,
            "counts": self.counts.iter().map(|(k, v)| (k.clone(), Value::from(*v))).collect::<serde_json::Map<_, _>>(),
            "total": self.counts.values().sum::<usize>(),
        })
    }
}

/// The section a memory belongs in: its kind, or "other" for a kind no section has.
fn section_of(kind: &str) -> &str {
    if MEMORY_KINDS.contains(&kind) {
        kind
    } else {
        "other"
    }
}

/// Parse a comma-separated section list. An unknown key is an error that names it and the keys there are.
pub fn parse_sections(list: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for k in list.split(',').map(|k| k.trim().to_ascii_lowercase()).filter(|k| !k.is_empty()) {
        if !SECTIONS.iter().any(|s| s.key == k) {
            let keys: Vec<&str> = SECTIONS.iter().map(|s| s.key).collect();
            return Err(MemoryError::Value(format!("unknown section {k:?}; sections are {}", keys.join(", "))));
        }
        if !out.contains(&k) {
            out.push(k);
        }
    }
    Ok(out)
}

fn active_memories(store: &ChatMemoryStore) -> Result<Vec<Memory>> {
    let mut mems = store.list_memories(&MemoryQuery { order: "observed_at DESC".into(), ..Default::default() })?;
    // most important first; among equals the newest (the query order, kept by a stable sort)
    mems.sort_by(|a, b| b.importance.partial_cmp(&a.importance).unwrap_or(std::cmp::Ordering::Equal));
    Ok(mems)
}

/// Every section with how many items it holds now, for the export page's checkboxes.
pub fn available(store: &ChatMemoryStore) -> Result<Value> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for m in store.list_memories(&MemoryQuery::default())? {
        *counts.entry(section_of(&m.kind).to_string()).or_default() += 1;
    }
    let graph = store.top_entities(GRAPH_LIMIT, None)?.len();
    let sections: Vec<Value> = SECTIONS
        .iter()
        .map(|s| {
            let n = if s.key == GRAPH { graph } else { counts.get(s.key).copied().unwrap_or(0) };
            json!({"key": s.key, "title": s.title, "about": s.about, "count": n})
        })
        .collect();
    Ok(json!({"sections": sections}))
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The date a memory is about if it has one, else the day it was learned.
fn day_of(m: &Memory) -> String {
    let d = m.event_time.as_deref().filter(|s| !s.is_empty()).unwrap_or(&m.observed_at);
    d.chars().take(10).collect()
}

struct GraphRow {
    name: String,
    etype: String,
    links: Vec<(String, String)>,
}

fn graph_rows(store: &ChatMemoryStore) -> Result<Vec<GraphRow>> {
    let ents = store.top_entities(GRAPH_LIMIT, None)?;
    let mut names: HashMap<String, String> = ents.iter().map(|e| (e.entity_id.clone(), e.name.clone())).collect();
    let mut rows = Vec::with_capacity(ents.len());
    for e in &ents {
        let mut links = Vec::new();
        for r in store.relations_for(&e.entity_id, Some("active"), 50)? {
            // each relation once: under its subject
            if r.subject_id != e.entity_id {
                continue;
            }
            if !names.contains_key(&r.object_id) {
                let n = store.get_entity(&r.object_id)?.map(|o| o.name).unwrap_or_else(|| r.object_id.clone());
                names.insert(r.object_id.clone(), n);
            }
            links.push((r.predicate.replace('_', " "), names[&r.object_id].clone()));
        }
        rows.push(GraphRow { name: e.name.clone(), etype: e.etype.clone(), links });
    }
    Ok(rows)
}

/// Build an export. `now` is the export time (ISO), passed in so tests are stable.
pub fn export(store: &ChatMemoryStore, opts: &ExportOptions, now: &str) -> Result<Export> {
    let chosen: Vec<&Section> = match &opts.sections {
        None => SECTIONS.iter().collect(),
        Some(keys) => SECTIONS.iter().filter(|s| keys.iter().any(|k| k == s.key)).collect(),
    };
    let wants_memories = chosen.iter().any(|s| s.key != GRAPH);
    let mems = if wants_memories { active_memories(store)? } else { Vec::new() };
    let mut by_section: HashMap<&str, Vec<&Memory>> = HashMap::new();
    for m in &mems {
        by_section.entry(section_of(&m.kind)).or_default().push(m);
    }
    let graph = if chosen.iter().any(|s| s.key == GRAPH) { graph_rows(store)? } else { Vec::new() };

    let mut counts = IndexMap::new();
    for s in &chosen {
        let n = if s.key == GRAPH { graph.len() } else { by_section.get(s.key).map_or(0, Vec::len) };
        counts.insert(s.key.to_string(), n);
    }
    let day: String = now.chars().take(10).collect();
    let empty: Vec<&Memory> = Vec::new();

    let (content, ext, mime) = match opts.format {
        Format::Json => {
            let sections: Vec<Value> = chosen
                .iter()
                .map(|s| {
                    let mut v = json!({"key": s.key, "title": s.title});
                    let o = v.as_object_mut().expect("object");
                    if s.key == GRAPH {
                        o.insert(
                            "entities".into(),
                            graph
                                .iter()
                                .map(|g| {
                                    json!({"name": g.name, "type": g.etype, "relations": g.links.iter()
                                        .map(|(p, t)| json!({"predicate": p, "object": t})).collect::<Vec<_>>()})
                                })
                                .collect(),
                        );
                    } else {
                        o.insert(
                            "memories".into(),
                            by_section
                                .get(s.key)
                                .unwrap_or(&empty)
                                .iter()
                                .map(|m| {
                                    json!({
                                        "id": m.memory_id, "text": m.text, "kind": m.kind, "subject": m.subject_name,
                                        "date": day_of(m), "event_time": m.event_time, "observed_at": m.observed_at,
                                        "importance": m.importance, "confidence": m.confidence,
                                    })
                                })
                                .collect(),
                        );
                    }
                    v
                })
                .collect();
            let doc =
                json!({"format": "neuralgraph-memory-export", "version": 1, "exported_at": now, "sections": sections});
            (serde_json::to_string_pretty(&doc).expect("json") + "\n", "json", "application/json")
        }
        Format::Markdown => {
            let total: usize = counts.values().sum();
            let mut md = format!(
                "# NeuralGraph memory export\n\nExported {day} · {total} item{} in {} section{}.\n",
                if total == 1 { "" } else { "s" },
                chosen.len(),
                if chosen.len() == 1 { "" } else { "s" },
            );
            for s in &chosen {
                md.push_str(&format!("\n## {}\n\n", s.title));
                if s.key == GRAPH {
                    if graph.is_empty() {
                        md.push_str("_Nothing here yet._\n");
                    }
                    for g in &graph {
                        md.push_str(&format!("- **{}**", one_line(&g.name)));
                        if !g.etype.is_empty() {
                            md.push_str(&format!(" ({})", g.etype));
                        }
                        if !g.links.is_empty() {
                            let l: Vec<String> = g.links.iter().map(|(p, t)| format!("{p} {}", one_line(t))).collect();
                            md.push_str(&format!(": {}", l.join("; ")));
                        }
                        md.push('\n');
                    }
                    continue;
                }
                let items = by_section.get(s.key).unwrap_or(&empty);
                if items.is_empty() {
                    md.push_str("_Nothing here yet._\n");
                }
                for m in items {
                    md.push_str(&format!("- {}", one_line(&m.text)));
                    if opts.dates {
                        md.push_str(&format!(" ({})", day_of(m)));
                    }
                    md.push('\n');
                }
            }
            (md, "md", "text/markdown")
        }
    };
    Ok(Export { filename: format!("neuralgraph-memory-{day}.{ext}"), mime, content, counts })
}
