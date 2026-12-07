use std::fs;
use std::path::Path;

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use recall_engine::{
    cli::AssetMode,
    commands::{import::run_chatgpt_import, serve, sync},
    read_model::{
        atlas_ref::{AtlasRefQuery, AtlasRefStatus},
        ReadRepository,
    },
};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use tower::ServiceExt;

#[test]
fn atlas_ref_resolves_without_writing_or_changing_v1() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("history.sqlite");
    let export_dir = tmp.path().join("export");
    fs::create_dir(&export_dir).unwrap();
    fs::write(export_dir.join("conversations-000.json"), export()).unwrap();

    sync::run_bind(
        db.clone(),
        "corpus-demo".to_string(),
        3,
        Some("acct-a".to_string()),
    )
    .unwrap();
    run_chatgpt_import(
        export_dir.clone(),
        db.clone(),
        AssetMode::External,
        None,
        false,
        None,
    )
    .unwrap();

    let before = counts(&db);
    let exact = resolve(
        &db,
        AtlasRefQuery {
            message_id: Some("msg-a".to_string()),
            ic: None,
            conversation_id: Some("conv-a".to_string()),
            virtual_project_id: Some("atlas-desk".to_string()),
            revision: None,
        },
    );
    assert_eq!(exact.status, AtlasRefStatus::Exact);
    assert_eq!(exact.revision.as_ref().unwrap().label, "V3.0");
    assert_eq!(exact.message.as_ref().unwrap().text, "alpha");
    assert_eq!(
        exact.graph_path,
        vec!["root-conv-a".to_string(), "node-a".to_string()]
    );
    assert!(!exact.graph_truncated);
    assert_eq!(exact.project.as_ref().unwrap().native.state, "unattested");
    assert_eq!(
        exact
            .project
            .as_ref()
            .unwrap()
            .virtual_project
            .as_ref()
            .unwrap()
            .id,
        "atlas-desk"
    );
    let ic = exact.message.as_ref().unwrap().ic;
    let other = resolve(
        &db,
        AtlasRefQuery {
            message_id: Some("msg-b".to_string()),
            ic: Some(ic),
            conversation_id: None,
            virtual_project_id: None,
            revision: None,
        },
    );
    assert_eq!(other.status, AtlasRefStatus::Mismatch);
    assert!(other.message.is_none());
    assert_eq!(other.candidates.len(), 2);
    assert!(other.graph_path.is_empty());

    let pinned = resolve(
        &db,
        AtlasRefQuery {
            message_id: Some("msg-a".to_string()),
            ic: Some(ic),
            conversation_id: None,
            virtual_project_id: None,
            revision: Some(99),
        },
    );
    assert_eq!(pinned.status, AtlasRefStatus::RevisionMismatch);
    assert!(pinned.message.is_none());
    assert!(pinned.project.is_none());
    assert!(!pinned.revision.as_ref().unwrap().matches_pin);
    assert_eq!(counts(&db), before);

    let batch = tmp.path().join("batch.json");
    fs::write(&batch, unknown_batch()).unwrap();
    sync::run_apply(batch, db.clone()).unwrap();
    let hidden = resolve(
        &db,
        AtlasRefQuery {
            message_id: Some("msg-c".to_string()),
            ic: None,
            conversation_id: Some("conv-b".to_string()),
            virtual_project_id: None,
            revision: None,
        },
    );
    assert_eq!(hidden.status, AtlasRefStatus::Exact);
    assert_eq!(hidden.revision.as_ref().unwrap().label, "V3.1");
    assert_eq!(hidden.project.as_ref().unwrap().native.state, "unknown");
    assert!(hidden
        .project
        .as_ref()
        .unwrap()
        .native
        .provider_project_id
        .is_none());

    let project = tmp.path().join("project.json");
    fs::write(&project, known_project_batch()).unwrap();
    sync::run_apply(project, db.clone()).unwrap();
    let known = resolve(
        &db,
        AtlasRefQuery {
            message_id: Some("msg-a".to_string()),
            ic: Some(ic),
            conversation_id: Some("conv-a".to_string()),
            virtual_project_id: Some("atlas-desk".to_string()),
            revision: None,
        },
    );
    assert_eq!(known.status, AtlasRefStatus::Exact);
    assert_eq!(known.project.as_ref().unwrap().native.state, "known");
    assert_eq!(
        known
            .project
            .as_ref()
            .unwrap()
            .native
            .provider_project_id
            .as_deref(),
        Some("proj-1")
    );
    assert_eq!(
        known
            .project
            .as_ref()
            .unwrap()
            .virtual_project
            .as_ref()
            .unwrap()
            .id,
        "atlas-desk"
    );

    let writer = Connection::open(&db).unwrap();
    writer
        .execute("UPDATE messages SET is_active = 0 WHERE id = 'msg-a'", [])
        .unwrap();
    drop(writer);
    let inactive = resolve(
        &db,
        AtlasRefQuery {
            message_id: Some("msg-a".to_string()),
            ic: Some(ic),
            conversation_id: Some("conv-a".to_string()),
            virtual_project_id: None,
            revision: None,
        },
    );
    assert_eq!(inactive.status, AtlasRefStatus::Inactive);
    assert_eq!(inactive.message.as_ref().unwrap().ic, ic);
    assert_eq!(inactive.message.as_ref().unwrap().text, "alpha");
    assert!(inactive.graph_path.iter().any(|node| node == "node-a"));
    assert_eq!(inactive.revision.as_ref().unwrap().label, "V3.2");

    let writable = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    let memberships_before: i64 = writable
        .query_row("SELECT COUNT(*) FROM project_memberships", [], |row| {
            row.get(0)
        })
        .unwrap();
    drop(writable);
    let _ = resolve(
        &db,
        AtlasRefQuery {
            message_id: Some("msg-b".to_string()),
            ic: None,
            conversation_id: None,
            virtual_project_id: Some("atlas-desk".to_string()),
            revision: None,
        },
    );
    let after = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let memberships_after: i64 = after
        .query_row("SELECT COUNT(*) FROM project_memberships", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(memberships_before, memberships_after);
    let refused = after.execute("UPDATE messages SET is_active = 0", []);
    assert!(refused.is_err());
}

#[tokio::test]
async fn legacy_v1_routes_keep_their_shape_beside_atlas_ref() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("history.sqlite");
    let export_dir = tmp.path().join("export");
    fs::create_dir(&export_dir).unwrap();
    fs::write(export_dir.join("conversations-000.json"), export()).unwrap();
    sync::run_bind(
        db.clone(),
        "corpus-demo".to_string(),
        3,
        Some("acct-a".to_string()),
    )
    .unwrap();
    run_chatgpt_import(
        export_dir,
        db.clone(),
        AssetMode::External,
        None,
        false,
        None,
    )
    .unwrap();

    let (status, meta) = get(serve::app(db.clone(), None), "/v1/meta").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(meta["api_schema_version"], "1");
    assert_eq!(meta["generation"], 3);
    assert_eq!(meta["minor"], 0);
    assert!(meta.get("schema").is_none());

    let (status, message) = get(serve::app(db.clone(), None), "/v1/messages/msg-b").await;
    assert_eq!(status, StatusCode::OK);
    let stable = message["stable_reference"].as_str().unwrap();
    let (status, reference) = get(
        serve::app(db.clone(), None),
        &format!("/v1/references/{}", path_encode(stable)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reference["message"]["message_id"], "msg-b");
    assert!(reference.get("graph_path").is_none());

    let (status, missing) = get(serve::app(db.clone(), None), "/v1/references/ref:missing").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(missing.as_str().unwrap_or_default().len() < 200);

    let (status, document) = get(
        serve::app(db.clone(), None),
        "/v1/atlas-ref?message_id=msg-a&conversation_id=conv-a",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(document["schema"], "atlas-ref/v1");
    assert_eq!(document["status"], "exact");
    assert_eq!(document["graph_path"][0], "root-conv-a");

    let (status, _) = get(serve::app(db, None), "/v1/atlas-ref").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

fn resolve(
    db: &Path,
    query: AtlasRefQuery,
) -> recall_engine::read_model::atlas_ref::AtlasRefDocument {
    ReadRepository::open_read_only(db)
        .unwrap()
        .resolve_atlas_ref(&query)
        .unwrap()
}

fn counts(db: &Path) -> (i64, i64, i64) {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let messages: i64 = conn
        .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
        .unwrap();
    let revision: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(revision), 0) FROM canonical_revisions",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let memberships: i64 = conn
        .query_row("SELECT COUNT(*) FROM project_memberships", [], |row| {
            row.get(0)
        })
        .unwrap();
    (messages, revision, memberships)
}

async fn get(app: axum::Router, uri: &str) -> (StatusCode, Value) {
    let response = app
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value = serde_json::from_slice(&body)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()));
    (status, value)
}

fn path_encode(value: &str) -> String {
    value
        .as_bytes()
        .iter()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'.' | b'_' | b'~') {
                char::from(*byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn export() -> String {
    r#"[{"id":"conv-a","title":"conv-a","create_time":1700000000.0,"update_time":1700000002.0,"current_node":"node-b","mapping":{"root-conv-a":{"id":"root-conv-a","parent":null,"message":null},"node-a":{"id":"node-a","parent":"root-conv-a","message":{"id":"msg-a","author":{"role":"user"},"create_time":1700000001.0,"content":{"content_type":"text","parts":["alpha"]},"metadata":{}}},"node-b":{"id":"node-b","parent":"node-a","message":{"id":"msg-b","author":{"role":"assistant"},"create_time":1700000002.0,"content":{"content_type":"text","parts":["suite"]},"metadata":{}}}}}]"#.to_string()
}

fn unknown_batch() -> String {
    r#"{
      "schema": "recallengine-sync/v1",
      "batch_id": "batch-hidden",
      "corpus_id": "corpus-demo",
      "account_fingerprint": "acct-a",
      "source": "chatgpt_web_capture",
      "captured_at": "2026-12-01T13:00:00Z",
      "scope": "current_chat",
      "coverage": "partial",
      "status": "complete",
      "requested_ids": [],
      "failed_ids": [],
      "conversations": [{
        "provider_id": "conv-b",
        "observed_at": "2026-12-01T13:00:01Z",
        "completeness": "partial_graph",
        "current_provider_node_id": "node-c",
        "project": {"observed": false},
        "nodes": [
          {"provider_id": "root-conv-b", "parent_id": null, "message": null},
          {"provider_id": "node-c", "parent_id": "root-conv-b", "message": {
            "provider_id": "msg-c", "role": "user", "create_time": 1796126401.0, "parts": ["branche"]
          }}
        ]
      }]
    }"#
    .to_string()
}

fn known_project_batch() -> String {
    r#"{
      "schema": "recallengine-sync/v1",
      "batch_id": "batch-project",
      "corpus_id": "corpus-demo",
      "account_fingerprint": "acct-a",
      "source": "chatgpt_web_capture",
      "captured_at": "2026-12-03T12:00:00Z",
      "scope": "current_chat",
      "coverage": "partial",
      "status": "complete",
      "requested_ids": [],
      "failed_ids": [],
      "conversations": [{
        "provider_id": "conv-a",
        "observed_at": "2026-12-03T12:00:01Z",
        "completeness": "partial_graph",
        "current_provider_node_id": "node-b",
        "project": {"observed": true, "provider_project_id": "proj-1"},
        "nodes": [{
          "provider_id": "node-b",
          "parent_id": "node-a",
          "message": {"provider_id": "msg-b", "role": "assistant", "create_time": 1700000002.0, "parts": ["suite"]}
        }]
      }]
    }"#
    .to_string()
}
