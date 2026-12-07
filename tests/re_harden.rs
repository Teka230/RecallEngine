use std::fs;
use std::path::{Path, PathBuf};

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use recall_engine::cli::AssetMode;
use recall_engine::commands::{import::run_chatgpt_import, serve};
use recall_engine::storage::Database;
use serde_json::Value;
use tower::ServiceExt;

fn conversation(id: &str, node: &str, message: &str, text: &str) -> String {
    format!(
        r#"[{{
  "id": "{id}",
  "title": "{id}",
  "create_time": 1700000000.0,
  "update_time": 1700000001.0,
  "current_node": "{node}",
  "mapping": {{
    "root-{id}": {{"id": "root-{id}", "parent": null, "message": null}},
    "{node}": {{
      "id": "{node}",
      "parent": "root-{id}",
      "message": {{
        "id": "{message}",
        "author": {{"role": "user"}},
        "create_time": 1700000001.0,
        "content": {{"content_type": "text", "parts": ["{text}"]}},
        "metadata": {{}}
      }}
    }}
  }}
}}]"#
    )
}

fn write_export(dir: &Path, shards: &[(&str, &str)]) {
    fs::create_dir_all(dir).unwrap();
    for (name, body) in shards {
        fs::write(dir.join(name), body).unwrap();
    }
}

fn import(dir: &Path, db: &Path) -> recall_engine::Result<()> {
    run_chatgpt_import(
        dir.to_path_buf(),
        db.to_path_buf(),
        AssetMode::External,
        None,
        false,
        None,
    )
}

fn active_ic(db: &Path, message_id: &str) -> (i64, i64) {
    let database = Database::open(db).unwrap();
    database
        .connection()
        .query_row(
            "SELECT ic, is_active FROM messages WHERE id = ?1",
            [message_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

fn revision_of(db: &Path) -> (i64, i64, i64, String) {
    let database = Database::open(db).unwrap();
    database
        .connection()
        .query_row(
            "SELECT revision, generation, minor, coverage
             FROM canonical_revisions ORDER BY revision DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
}

fn latest_run_status(db: &Path) -> String {
    let database = Database::open(db).unwrap();
    database
        .connection()
        .query_row(
            "SELECT status FROM import_runs ORDER BY rowid DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn issue_codes(db: &Path) -> Vec<String> {
    let database = Database::open(db).unwrap();
    let mut statement = database
        .connection()
        .prepare("SELECT code FROM import_issues ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<String>, _>>()
        .unwrap()
}

async fn meta(db: PathBuf) -> Value {
    let response = serve::app(db, None)
        .oneshot(
            Request::builder()
                .uri("/v1/meta")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn catalog_rejection_rolls_back_and_keeps_the_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let export = tmp.path().join("export");
    let db = tmp.path().join("history.sqlite");
    write_export(
        &export,
        &[(
            "conversations-000.json",
            &conversation("conv-a", "node-a", "msg-a", "alpha"),
        )],
    );
    import(&export, &db).expect("first import");
    let before = active_ic(&db, "msg-a");
    let published = revision_of(&db);

    write_export(
        &export,
        &[(
            "conversations-000.json",
            &conversation("conv-a", "node-a", "msg-a", "alpha rewritten"),
        )],
    );
    fs::write(
        export.join("conversation_asset_file_names.json"),
        r#"{"../outside.dat": "secret.png"}"#,
    )
    .unwrap();

    let error = import(&export, &db).expect_err("unsafe catalog must fail");
    assert!(error.to_string().contains("unsafe asset key"));
    assert_eq!(active_ic(&db, "msg-a"), before);
    assert_eq!(revision_of(&db), published);
    assert_eq!(latest_run_status(&db), "failed");
    assert!(issue_codes(&db)
        .iter()
        .any(|code| code == "CANONICAL_ROLLBACK"));
    let text: String = Database::open(&db)
        .unwrap()
        .connection()
        .query_row(
            "SELECT text_content FROM content_blocks WHERE message_id = 'msg-a'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(text, "alpha");
}

#[test]
fn redistributed_fragments_keep_ic_and_absence_is_not_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let export = tmp.path().join("export");
    let db = tmp.path().join("history.sqlite");
    write_export(
        &export,
        &[
            (
                "conversations-000.json",
                &conversation("conv-a", "node-a", "msg-a", "alpha"),
            ),
            (
                "conversations-001.json",
                &conversation("conv-b", "node-b", "msg-b", "beta"),
            ),
        ],
    );
    import(&export, &db).expect("initial shards");
    let ic_a = active_ic(&db, "msg-a");
    let ic_b = active_ic(&db, "msg-b");

    write_export(
        &export,
        &[
            (
                "conversations-000.json",
                &conversation("conv-b", "node-b", "msg-b", "beta"),
            ),
            (
                "conversations-001.json",
                &conversation("conv-a", "node-a", "msg-a", "alpha"),
            ),
        ],
    );
    import(&export, &db).expect("redistributed shards");
    assert_eq!(active_ic(&db, "msg-a"), ic_a);
    assert_eq!(active_ic(&db, "msg-b"), ic_b);
    assert_eq!(revision_of(&db).1, 2);

    write_export(
        &export,
        &[(
            "conversations-000.json",
            &conversation("conv-b", "node-b", "msg-b", "beta"),
        )],
    );
    fs::remove_file(export.join("conversations-001.json")).unwrap();
    import(&export, &db).expect("absence stays active");
    assert_eq!(active_ic(&db, "msg-a"), ic_a);
    assert_eq!(active_ic(&db, "msg-b"), ic_b);
    assert!(issue_codes(&db)
        .iter()
        .any(|code| code == "ABSENT_NOT_DELETED"));
}

#[test]
fn sidecar_only_change_imports_without_a_new_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let export = tmp.path().join("export");
    let db = tmp.path().join("history.sqlite");
    write_export(
        &export,
        &[(
            "conversations-000.json",
            &conversation("conv-a", "node-a", "msg-a", "alpha"),
        )],
    );
    fs::write(
        export.join("message_feedback.json"),
        r#"[{"id":"fb-1","message_id":"msg-a","rating":"thumbs_up","text":"Good"}]"#,
    )
    .unwrap();
    import(&export, &db).expect("import with feedback");
    let published = revision_of(&db);

    fs::write(
        export.join("message_feedback.json"),
        r#"[{"id":"fb-1","message_id":"msg-a","rating":"thumbs_up","text":"Good"},{"id":"fb-2","message_id":"msg-a","rating":"thumbs_down","text":"Later"}]"#,
    )
    .unwrap();
    import(&export, &db).expect("sidecar only");

    let feedback: i64 = Database::open(&db)
        .unwrap()
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM feedback WHERE is_active = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(feedback, 2);
    assert_eq!(revision_of(&db), published);
    assert_eq!(latest_run_status(&db), "completed");
}

#[tokio::test]
async fn failed_import_and_a_running_run_do_not_move_the_published_tip() {
    let tmp = tempfile::tempdir().unwrap();
    let export = tmp.path().join("export");
    let db = tmp.path().join("history.sqlite");
    write_export(
        &export,
        &[(
            "conversations-000.json",
            &conversation("conv-a", "node-a", "msg-a", "alpha"),
        )],
    );
    import(&export, &db).expect("committed export");

    let database = Database::open(&db).unwrap();
    database
        .connection()
        .execute(
            "INSERT INTO import_runs (id, source_root, started_at, status, strict_mode)
             VALUES ('crash-run', '/tmp/crash', '2099-01-01T00:00:00Z', 'running', 0)",
            [],
        )
        .unwrap();
    drop(database);

    let first = meta(db.clone()).await;
    let second = meta(db.clone()).await;
    assert_eq!(first, second);
    assert_eq!(first["revision"], 1);
    assert_eq!(first["minor"], 0);
    assert_eq!(first["coverage"], "official_export");
    assert!(first["snapshot_id"]
        .as_str()
        .unwrap()
        .starts_with("import-run:"));
    assert_ne!(first["snapshot_id"], "import-run:crash-run");

    fs::write(export.join("conversations-000.json"), "{").unwrap();
    import(&export, &db).expect_err("broken shard");
    assert_eq!(latest_run_status(&db), "failed");
    assert_eq!(active_ic(&db, "msg-a").1, 1);

    let after = meta(db).await;
    assert_eq!(after["revision"], first["revision"]);
    assert_eq!(after["snapshot_id"], first["snapshot_id"]);
    assert_eq!(after["committed"], true);
}
