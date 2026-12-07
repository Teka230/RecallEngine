use std::fs;
use std::path::Path;

use recall_engine::cli::AssetMode;
use recall_engine::commands::import::run_chatgpt_import;
use recall_engine::commands::sync::{apply_bytes, inspect_bytes};
use recall_engine::storage::Database;
use rusqlite::Connection;

fn conversation(
    id: &str,
    node: &str,
    message: &str,
    text: &str,
    update_time: &str,
    title: &str,
) -> String {
    format!(
        r#"[{{
  "id": "{id}",
  "title": "{title}",
  "create_time": 1700000000.0,
  "update_time": {update_time},
  "current_node": "{node}",
  "mapping": {{
    "root-{id}": {{"id": "root-{id}", "parent": null, "message": null}},
    "{node}": {{
      "id": "{node}",
      "parent": "root-{id}",
      "message": {{
        "id": "{message}",
        "author": {{"role": "user"}},
        "create_time": {update_time},
        "content": {{"content_type": "text", "parts": ["{text}"]}},
        "metadata": {{}}
      }}
    }}
  }}
}}]"#
    )
}

fn envelope(batch_id: &str, account: &str, at: &str, conversation: &str) -> Vec<u8> {
    format!(
        r#"{{
  "schema": "recallengine-sync/v1",
  "batch_id": "{batch_id}",
  "corpus_id": "corpus-demo",
  "account_fingerprint": "{account}",
  "source": "chatgpt_web_capture",
  "captured_at": "{at}",
  "scope": "current_chat",
  "coverage": "partial",
  "status": "complete",
  "requested_ids": [],
  "failed_ids": [],
  "conversations": [{conversation}]
}}"#
    )
    .into_bytes()
}

fn message_node(node: &str, parent: &str, message: &str, text: &str) -> String {
    format!(
        r#"{{
          "provider_id": "{node}",
          "parent_id": "{parent}",
          "message": {{
            "provider_id": "{message}",
            "role": "user",
            "create_time": 1796126401.0,
            "parts": ["{text}"]
          }}
        }}"#
    )
}

fn known_delta(project: &str, extra_nodes: &str) -> String {
    format!(
        r#"{{
          "provider_id": "conv-a",
          "observed_at": "2026-12-01T12:00:01Z",
          "completeness": "partial_graph",
          "current_provider_node_id": "node-b",
          "project": {project},
          "nodes": [{extra_nodes}]
        }}"#
    )
}

fn open(db: &Path) -> Connection {
    Database::open(db)
        .unwrap()
        .connection()
        .execute("SELECT 1", [])
        .ok();
    Connection::open(db).unwrap()
}

fn label_of(report: &recall_engine::commands::sync::SyncReport) -> String {
    report.tip.as_ref().expect("tip").label.clone()
}

fn message_state(db: &Path, id: &str) -> Option<(i64, i64, String)> {
    let conn = open(db);
    conn.query_row(
        "SELECT m.ic, m.is_active, COALESCE(cb.text_content, '')
         FROM messages m
         LEFT JOIN content_blocks cb ON cb.message_id = m.id AND cb.ordinal = 0
         WHERE m.id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .ok()
}

fn max_ic(db: &Path) -> i64 {
    open(db)
        .query_row("SELECT COALESCE(MAX(ic), 0) FROM messages", [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn qualification_matrix_publishes_only_acknowledged_revisions() {
    let tmp = tempfile::tempdir().unwrap();
    let export = tmp.path().join("export");
    let db = tmp.path().join("history.sqlite");
    fs::create_dir_all(&export).unwrap();
    fs::write(
        export.join("conversations-000.json"),
        conversation(
            "conv-a",
            "node-a",
            "msg-a",
            "alpha",
            "1700000001.0",
            "conv-a",
        ),
    )
    .unwrap();

    let database = Database::open(&db).unwrap();
    database
        .bind_corpus("corpus-demo", 3, Some("acct-a"))
        .unwrap();
    drop(database);
    run_chatgpt_import(
        export.clone(),
        db.clone(),
        AssetMode::External,
        None,
        false,
        None,
    )
    .expect("official export");

    let original = message_state(&db, "msg-a").unwrap();
    assert_eq!(original.1, 1);
    let inspected = inspect_bytes(
        &db,
        &envelope(
            "batch-1",
            "acct-a",
            "2026-12-01T12:00:00Z",
            &known_delta(
                r#"{"observed": true, "provider_project_id": "proj-1"}"#,
                &message_node("node-b", "node-a", "msg-b", "suite"),
            ),
        ),
    )
    .unwrap();
    assert!(inspected.ok);
    assert!(inspected.would_publish);
    assert!(!inspected.mutated);
    assert!(inspected.published.is_none());
    assert_eq!(label_of(&inspected), "V3.0");
    assert!(inspected
        .preserved_message_ids
        .iter()
        .any(|id| id == "msg-a"));
    assert!(message_state(&db, "msg-b").is_none());
    let batches: i64 = open(&db)
        .query_row("SELECT COUNT(*) FROM source_batches", [], |row| row.get(0))
        .unwrap();
    assert_eq!(batches, 0, "inspection does not store the batch");

    let batch_one = envelope(
        "batch-1",
        "acct-a",
        "2026-12-01T12:00:00Z",
        &known_delta(
            r#"{"observed": true, "provider_project_id": "proj-1"}"#,
            &message_node("node-b", "node-a", "msg-b", "suite"),
        ),
    );
    let applied = apply_bytes(&db, &batch_one).unwrap();
    assert!(applied.ok);
    assert_eq!(label_of(&applied), "V3.1");
    assert_eq!(applied.published.as_ref().unwrap().label, "V3.1");
    assert_eq!(applied.tip.as_ref().unwrap().coverage, "partial_graph");
    let known = message_state(&db, "msg-a").unwrap();
    let added = message_state(&db, "msg-b").unwrap();
    assert_eq!(known.0, original.0, "known conversation keeps its IC");
    assert_eq!(known.2, "alpha");
    assert_eq!(added.1, 1);
    assert_eq!(added.2, "suite");
    assert_ne!(added.0, known.0);

    let replay = apply_bytes(&db, &batch_one).unwrap();
    assert!(replay.ok);
    assert_eq!(replay.code.as_deref(), Some("replay"));
    assert!(replay.published.is_none());
    assert!(!replay.mutated);
    assert_eq!(label_of(&replay), "V3.1");
    assert_eq!(message_state(&db, "msg-b").unwrap().0, added.0);

    let ic_before_failure = max_ic(&db);
    let failed = apply_bytes(
        &db,
        &envelope(
            "batch-fatal",
            "acct-a",
            "2026-12-01T12:05:00Z",
            &format!(
                r#"{{
                  "provider_id": "conv-x",
                  "observed_at": "2026-12-01T12:05:01Z",
                  "completeness": "partial_graph",
                  "project": {{"observed": false}},
                  "nodes": [{}]
                }}"#,
                message_node("node-x", "missing-parent", "msg-x", "nope")
            ),
        ),
    )
    .unwrap();
    assert!(!failed.ok);
    assert_eq!(failed.code.as_deref(), Some("unresolved_parent"));
    assert!(failed.published.is_none());
    assert_eq!(label_of(&failed), "V3.1");
    assert!(message_state(&db, "msg-x").is_none());
    assert_eq!(
        max_ic(&db),
        ic_before_failure,
        "a rolled back apply consumes no IC"
    );
    let fatal_stored: i64 = open(&db)
        .query_row(
            "SELECT COUNT(*) FROM source_batches WHERE batch_id = 'batch-fatal'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(fatal_stored, 0);

    let batch_two = envelope(
        "batch-2",
        "acct-a",
        "2026-12-01T13:00:00Z",
        &format!(
            r#"{{
              "provider_id": "conv-b",
              "observed_at": "2026-12-01T13:00:01Z",
              "completeness": "partial_graph",
              "current_provider_node_id": "node-c",
              "project": {{"observed": false}},
              "nodes": [
                {{"provider_id": "root-conv-b", "parent_id": null, "message": null}},
                {}
              ]
            }}"#,
            message_node("node-c", "root-conv-b", "msg-c", "branche")
        ),
    );
    let second = apply_bytes(&db, &batch_two).unwrap();
    assert!(second.ok);
    assert_eq!(label_of(&second), "V3.2");
    let created = message_state(&db, "msg-c").unwrap();
    assert_eq!(created.0, ic_before_failure + 1);
    assert_eq!(created.2, "branche");
    assert_eq!(message_state(&db, "msg-a").unwrap().0, original.0);
    assert_eq!(
        message_state(&db, "msg-a").unwrap().1,
        1,
        "a message absent from the delta stays"
    );
    let replay_two = apply_bytes(&db, &batch_two).unwrap();
    assert_eq!(message_state(&db, "msg-c").unwrap().0, created.0);
    assert_eq!(label_of(&replay_two), "V3.2");
    let unknown: (String, Option<String>) = open(&db)
        .query_row(
            "SELECT state, provider_project_id FROM project_memberships
             WHERE provider_conversation_id = 'conv-b' AND valid_to IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(unknown.0, "unknown");
    assert!(unknown.1.is_none());

    let conflict = apply_bytes(
        &db,
        &envelope(
            "batch-conflict",
            "acct-a",
            "2026-12-02T12:00:00Z",
            &format!(
                r#"{{
                  "provider_id": "conv-a",
                  "observed_at": "2026-12-02T12:00:01Z",
                  "completeness": "partial_graph",
                  "project": {{"observed": true, "provider_project_id": "proj-1"}},
                  "nodes": [{}, {}]
                }}"#,
                message_node("node-a", "root-conv-a", "msg-a", "alpha-live"),
                message_node("node-b", "node-a", "msg-b", "suite")
            ),
        ),
    )
    .unwrap();
    assert!(conflict.ok);
    assert!(
        conflict.published.is_none(),
        "a traced conflict is not a content revision"
    );
    assert_eq!(label_of(&conflict), "V3.2");
    assert_eq!(conflict.conflicts, vec!["msg-a".to_string()]);
    assert_eq!(message_state(&db, "msg-a").unwrap().2, "alpha");
    let conflict_rows: i64 = open(&db)
        .query_row(
            "SELECT COUNT(*) FROM content_variants
             WHERE message_id = 'msg-a' AND source = 'sync' AND status = 'conflict'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(conflict_rows, 1);

    let moved = apply_bytes(
        &db,
        &envelope(
            "batch-project",
            "acct-a",
            "2026-12-03T12:00:00Z",
            &known_delta(
                r#"{"observed": true, "provider_project_id": "proj-2"}"#,
                &message_node("node-b", "node-a", "msg-b", "suite"),
            ),
        ),
    )
    .unwrap();
    assert!(moved.ok);
    assert_eq!(moved.published.as_ref().unwrap().label, "V3.3");
    let memberships: Vec<(Option<String>, i64)> = {
        let conn = open(&db);
        let mut statement = conn
            .prepare(
                "SELECT provider_project_id, valid_to IS NULL
                 FROM project_memberships
                 WHERE provider_conversation_id = 'conv-a'
                 ORDER BY id",
            )
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(
        memberships,
        vec![
            (Some("proj-1".to_string()), 0),
            (Some("proj-2".to_string()), 1)
        ]
    );

    let hidden = apply_bytes(
        &db,
        &envelope(
            "batch-hidden-project",
            "acct-a",
            "2026-12-04T12:00:00Z",
            &known_delta(
                r#"{"observed": false}"#,
                &message_node("node-b", "node-a", "msg-b", "suite"),
            ),
        ),
    )
    .unwrap();
    assert!(hidden.ok);
    assert!(hidden.published.is_none());
    assert_eq!(label_of(&hidden), "V3.3");
    let current_project: (String, Option<String>) = open(&db)
        .query_row(
            "SELECT state, provider_project_id FROM project_memberships
             WHERE provider_conversation_id = 'conv-a' AND valid_to IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(current_project.0, "known");
    assert_eq!(current_project.1.as_deref(), Some("proj-2"));

    let blocked = apply_bytes(
        &db,
        &envelope(
            "batch-other-account",
            "acct-b",
            "2026-12-05T12:00:00Z",
            &known_delta(
                r#"{"observed": true, "provider_project_id": "proj-9"}"#,
                &message_node("node-z", "node-a", "msg-z", "other"),
            ),
        ),
    )
    .unwrap();
    assert!(!blocked.ok);
    assert_eq!(blocked.code.as_deref(), Some("account_changed"));
    assert!(!blocked.mutated);
    assert_eq!(label_of(&blocked), "V3.3");
    assert!(message_state(&db, "msg-z").is_none());

    fs::write(
        export.join("conversations-000.json"),
        conversation(
            "conv-a",
            "node-a",
            "msg-a",
            "alpha-stale",
            "1760000000.0",
            "older-title",
        ),
    )
    .unwrap();
    run_chatgpt_import(export, db.clone(), AssetMode::External, None, false, None)
        .expect("official export constituted before the latest sync");

    let published = Database::open(&db)
        .unwrap()
        .canonical_tip()
        .unwrap()
        .unwrap();
    assert_eq!(published.label(), "V4.0");
    assert_eq!(published.minor, 0);
    assert_eq!(published.coverage, "official_export");
    let after = message_state(&db, "msg-a").unwrap();
    assert_eq!(after.0, original.0);
    assert_eq!(after.2, "alpha");
    assert_eq!(message_state(&db, "msg-b").unwrap().0, added.0);
    assert_eq!(message_state(&db, "msg-b").unwrap().2, "suite");
    assert_eq!(message_state(&db, "msg-c").unwrap().0, created.0);
    let title: String = open(&db)
        .query_row(
            "SELECT title FROM conversations WHERE id = 'conv-a'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(title, "conv-a");
    let current_node: String = open(&db)
        .query_row(
            "SELECT current_node_id FROM conversations WHERE id = 'conv-a'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current_node, "node-b");
    let kept_project: String = open(&db)
        .query_row(
            "SELECT provider_project_id FROM project_memberships
             WHERE provider_conversation_id = 'conv-a' AND valid_to IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(kept_project, "proj-2");
    let variants: i64 = open(&db)
        .query_row(
            "SELECT COUNT(*) FROM content_variants WHERE message_id = 'msg-a'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        variants >= 2,
        "sync conflict and the older official payload stay traced"
    );
}
