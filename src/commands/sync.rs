use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::domain::digest::plain_text;
use crate::error::{RecallError, Result};
use crate::import::sync::{
    parse_sync_batch, payload_sha256, SyncBatch, SyncMessage, MAX_BATCH_BYTES,
};
use crate::storage::sqlite::{CanonicalTip, Database};

pub const REPORT_SCHEMA: &str = "recallengine-sync-report/v1";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TipView {
    pub revision: i64,
    pub generation: i64,
    pub minor: i64,
    pub label: String,
    pub coverage: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct SyncReport {
    pub schema: &'static str,
    pub action: &'static str,
    pub ok: bool,
    pub code: Option<String>,
    pub tip: Option<TipView>,
    pub published: Option<TipView>,
    pub mutated: bool,
    pub would_publish: bool,
    pub preserved_message_ids: Vec<String>,
    pub conflicts: Vec<String>,
    pub new_message_ids: Vec<String>,
    pub issues: Vec<String>,
}

pub fn inspect_bytes(db_path: &Path, bytes: &[u8]) -> Result<SyncReport> {
    let db = Database::open(db_path)?;
    db.connection().execute_batch("PRAGMA query_only = ON;")?;
    assess(&db, bytes, false)
}

pub fn apply_bytes(db_path: &Path, bytes: &[u8]) -> Result<SyncReport> {
    let db = Database::open(db_path)?;
    assess(&db, bytes, true)
}

pub fn run_bind(
    db: PathBuf,
    corpus: String,
    generation: i64,
    account: Option<String>,
) -> Result<()> {
    let database = Database::open(&db)?;
    database.bind_corpus(&corpus, generation, account.as_deref())?;
    let tip = database.canonical_tip()?;
    let body = serde_json::json!({
        "schema": "recallengine-corpus-binding/v1",
        "ok": true,
        "corpus_id": corpus,
        "generation": generation,
        "account_fingerprint": account,
        "tip": tip.as_ref().map(tip_view),
    });
    println!("{}", serde_json::to_string_pretty(&body)?);
    Ok(())
}

pub fn run_inspect(file: PathBuf, db: PathBuf) -> Result<()> {
    finish("inspect", inspect_bytes(&db, &std::fs::read(file)?)?)
}

pub fn run_apply(file: PathBuf, db: PathBuf) -> Result<()> {
    finish("apply", apply_bytes(&db, &std::fs::read(file)?)?)
}

fn finish(action: &str, report: SyncReport) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&report)?);
    if report.ok {
        Ok(())
    } else {
        Err(RecallError::msg(format!(
            "sync {action} refused: {}",
            report.code.unwrap_or_else(|| "refused".to_string())
        )))
    }
}

fn assess(db: &Database, bytes: &[u8], write: bool) -> Result<SyncReport> {
    let action = if write { "apply" } else { "inspect" };
    let tip = db.canonical_tip()?;
    if bytes.len() > MAX_BATCH_BYTES {
        return Ok(empty_report(
            action,
            false,
            Some("payload_too_large".to_string()),
            &tip,
            vec!["batch exceeds the accepted size".to_string()],
        ));
    }
    let batch = match parse_sync_batch(bytes) {
        Ok(batch) => batch,
        Err(error) => {
            return Ok(empty_report(
                action,
                false,
                Some(error.code.to_string()),
                &tip,
                vec![error.message],
            ));
        }
    };
    let sha = payload_sha256(bytes);
    if let Some(code) = refusal(db, &batch, &sha)? {
        return Ok(empty_report(
            action,
            code == "replay",
            Some(code.to_string()),
            &tip,
            Vec::new(),
        ));
    }
    let plan = plan(db, &batch)?;
    if !write {
        return Ok(report_from_plan(action, &tip, None, false, &plan));
    }
    if plan.fatal.is_some() {
        rollback_provisional(db, &batch, &plan)?;
        return Ok(report_from_plan(action, &tip, None, false, &plan));
    }
    let published = execute(db, &batch, &sha, bytes.len() as i64, &plan)?;
    let tip = db.canonical_tip()?;
    Ok(report_from_plan(action, &tip, published, true, &plan))
}

fn refusal(db: &Database, batch: &SyncBatch, sha: &str) -> Result<Option<&'static str>> {
    if db.canonical_tip()?.is_none() {
        return Ok(Some("no_canonical_tip"));
    }
    let binding: Option<(String, Option<String>)> = db
        .connection()
        .query_row(
            "SELECT corpus_id, account_fingerprint FROM corpus_binding LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((corpus_id, account)) = binding else {
        return Ok(Some("corpus_unbound"));
    };
    if corpus_id != batch.corpus_id {
        return Ok(Some("corpus_mismatch"));
    }
    if let Some(account) = account {
        if account != batch.account_fingerprint {
            return Ok(Some("account_changed"));
        }
    }
    let stored: Option<String> = db
        .connection()
        .query_row(
            "SELECT sha256 FROM source_batches WHERE batch_id = ?1",
            [&batch.batch_id],
            |row| row.get(0),
        )
        .optional()?;
    match stored {
        Some(existing) if existing == sha => Ok(Some("replay")),
        Some(_) => Ok(Some("batch_identity")),
        None => Ok(None),
    }
}

struct Plan {
    fatal: Option<&'static str>,
    conversations: Vec<String>,
    nodes: Vec<PlannedNode>,
    messages: Vec<PlannedMessage>,
    conflicts: Vec<PlannedConflict>,
    preserved_message_ids: Vec<String>,
    quarantined: Vec<String>,
    projects: Vec<PlannedProject>,
    node_moves: Vec<NodeMove>,
    epoch_bumps: Vec<EpochBump>,
}

impl Plan {
    fn publishes(&self) -> bool {
        self.fatal.is_none()
            && (!self.conversations.is_empty()
                || !self.nodes.is_empty()
                || !self.messages.is_empty()
                || !self.node_moves.is_empty()
                || self.projects.iter().any(|project| project.publishes))
    }
}

struct PlannedNode {
    conversation_id: String,
    id: String,
    parent_id: Option<String>,
    raw_json: String,
}

struct PlannedMessage {
    conversation_id: String,
    node_id: String,
    order: i32,
    observed_epoch: f64,
    message: SyncMessage,
}

struct PlannedConflict {
    message_id: String,
    digest: String,
    raw_json: String,
}

struct PlannedProject {
    conversation_id: String,
    observed_at: String,
    state: &'static str,
    project_id: Option<String>,
    publishes: bool,
    closes_current: bool,
}

struct NodeMove {
    conversation_id: String,
    node_id: String,
    epoch: f64,
}

struct EpochBump {
    conversation_id: String,
    epoch: f64,
    message_ids: Vec<String>,
}

fn plan(db: &Database, batch: &SyncBatch) -> Result<Plan> {
    let conn = db.connection();
    let mut plan = Plan {
        fatal: None,
        conversations: Vec::new(),
        nodes: Vec::new(),
        messages: Vec::new(),
        conflicts: Vec::new(),
        preserved_message_ids: Vec::new(),
        quarantined: Vec::new(),
        projects: Vec::new(),
        node_moves: Vec::new(),
        epoch_bumps: Vec::new(),
    };
    if !parents_resolve(conn, batch)? {
        plan.fatal = Some("unresolved_parent");
    }
    for conversation in &batch.conversations {
        let existing_conversation: Option<(Option<String>, Option<f64>)> = conn
            .query_row(
                "SELECT current_node_id, content_epoch FROM conversations WHERE id = ?1",
                [&conversation.provider_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if existing_conversation.is_none() {
            plan.conversations.push(conversation.provider_id.clone());
        }
        let mut batch_message_ids = HashSet::new();
        let mut bump_ids = Vec::new();
        for (order, node) in conversation.nodes.iter().enumerate() {
            match node_owner(conn, &node.provider_id)? {
                Some(owner) if owner != conversation.provider_id => {
                    plan.fatal = Some("identity_conflict");
                }
                Some(_) => {}
                None => plan.nodes.push(PlannedNode {
                    conversation_id: conversation.provider_id.clone(),
                    id: node.provider_id.clone(),
                    parent_id: node.parent_id.clone(),
                    raw_json: node.raw_json.clone(),
                }),
            }
            let Some(message) = &node.message else {
                continue;
            };
            batch_message_ids.insert(message.provider_id.clone());
            if message.quarantine.is_some() {
                plan.quarantined.push(message.provider_id.clone());
                continue;
            }
            match message_owner(conn, &message.provider_id)? {
                Some((owner, _)) if owner != conversation.provider_id => {
                    plan.fatal = Some("identity_conflict");
                }
                Some((_, stored_digest))
                    if stored_digest.as_deref() == Some(message.digest.as_str()) =>
                {
                    bump_ids.push(message.provider_id.clone());
                }
                Some(_) => {
                    plan.conflicts.push(PlannedConflict {
                        message_id: message.provider_id.clone(),
                        digest: message.digest.clone(),
                        raw_json: message.raw_json.clone(),
                    });
                    bump_ids.push(message.provider_id.clone());
                }
                None => plan.messages.push(PlannedMessage {
                    conversation_id: conversation.provider_id.clone(),
                    node_id: node.provider_id.clone(),
                    order: order as i32,
                    observed_epoch: conversation.observed_epoch,
                    message: message.clone(),
                }),
            }
        }
        if existing_conversation.is_some() {
            let absent = absent_messages(conn, &conversation.provider_id, &batch_message_ids)?;
            plan.preserved_message_ids.extend(absent);
        }
        if let Some(change) = project_change(conn, batch.corpus_id.as_str(), conversation)? {
            plan.projects.push(change);
        }
        if let Some((current_node, stored_epoch)) = existing_conversation.as_ref() {
            if let Some(target) = &conversation.current_node_id {
                let known_node = node_owner(conn, target)?.is_some()
                    || conversation
                        .nodes
                        .iter()
                        .any(|node| node.provider_id == *target);
                let newer = conversation.observed_epoch > stored_epoch.unwrap_or(f64::NEG_INFINITY);
                if known_node && newer && current_node.as_deref() != Some(target.as_str()) {
                    plan.node_moves.push(NodeMove {
                        conversation_id: conversation.provider_id.clone(),
                        node_id: target.clone(),
                        epoch: conversation.observed_epoch,
                    });
                }
            }
        }
        if !bump_ids.is_empty() || conversation.current_node_id.is_some() {
            plan.epoch_bumps.push(EpochBump {
                conversation_id: conversation.provider_id.clone(),
                epoch: conversation.observed_epoch,
                message_ids: bump_ids,
            });
        }
    }
    plan.messages.sort_by(|left, right| {
        left.message
            .create_time
            .unwrap_or(f64::MAX)
            .total_cmp(&right.message.create_time.unwrap_or(f64::MAX))
            .then(left.message.provider_id.cmp(&right.message.provider_id))
    });
    plan.preserved_message_ids.sort();
    plan.conflicts
        .sort_by(|left, right| left.message_id.cmp(&right.message_id));
    Ok(plan)
}

fn parents_resolve(conn: &rusqlite::Connection, batch: &SyncBatch) -> Result<bool> {
    let mut pending: Vec<(String, Option<String>)> = Vec::new();
    let mut ready = HashSet::new();
    for conversation in &batch.conversations {
        for node in &conversation.nodes {
            pending.push((node.provider_id.clone(), node.parent_id.clone()));
        }
    }
    loop {
        let before = pending.len();
        let mut rest = Vec::new();
        for (id, parent) in pending {
            let parent_ready = match &parent {
                None => true,
                Some(parent) => ready.contains(parent) || node_owner(conn, parent)?.is_some(),
            };
            if parent_ready {
                ready.insert(id);
            } else {
                rest.push((id, parent));
            }
        }
        pending = rest;
        if pending.is_empty() {
            return Ok(true);
        }
        if pending.len() == before {
            return Ok(false);
        }
    }
}

fn absent_messages(
    conn: &rusqlite::Connection,
    conversation_id: &str,
    present: &HashSet<String>,
) -> Result<Vec<String>> {
    let mut statement =
        conn.prepare("SELECT id FROM messages WHERE conversation_id = ?1 AND is_active = 1")?;
    let rows = statement.query_map([conversation_id], |row| row.get::<_, String>(0))?;
    let mut absent = Vec::new();
    for row in rows {
        let id = row?;
        if !present.contains(&id) {
            absent.push(id);
        }
    }
    Ok(absent)
}

fn node_owner(conn: &rusqlite::Connection, id: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT conversation_id FROM nodes WHERE id = ?1",
        [id],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

fn message_owner(
    conn: &rusqlite::Connection,
    id: &str,
) -> Result<Option<(String, Option<String>)>> {
    conn.query_row(
        "SELECT conversation_id, content_digest FROM messages WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(Into::into)
}

fn project_change(
    conn: &rusqlite::Connection,
    corpus_id: &str,
    conversation: &crate::import::sync::SyncConversation,
) -> Result<Option<PlannedProject>> {
    let current: Option<(Option<String>, String)> = conn
        .query_row(
            "SELECT provider_project_id, state FROM project_memberships
             WHERE corpus_id = ?1 AND provider_conversation_id = ?2 AND valid_to IS NULL
             LIMIT 1",
            params![corpus_id, conversation.provider_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if !conversation.project.observed {
        if current.is_some() {
            return Ok(None);
        }
        return Ok(Some(PlannedProject {
            conversation_id: conversation.provider_id.clone(),
            observed_at: conversation.observed_at.clone(),
            state: "unknown",
            project_id: None,
            publishes: false,
            closes_current: false,
        }));
    }
    let project_id = conversation.project.provider_project_id.clone();
    let same = matches!(
        &current,
        Some((Some(current_id), state))
            if state == "known" && project_id.as_ref() == Some(current_id)
    );
    if same {
        return Ok(None);
    }
    Ok(Some(PlannedProject {
        conversation_id: conversation.provider_id.clone(),
        observed_at: conversation.observed_at.clone(),
        state: "known",
        project_id,
        publishes: true,
        closes_current: current.is_some(),
    }))
}

fn rollback_provisional(db: &Database, batch: &SyncBatch, plan: &Plan) -> Result<()> {
    let conn = db.connection();
    conn.execute("BEGIN IMMEDIATE", [])?;
    let written = (|| -> Result<()> {
        insert_sync_run(db, batch)?;
        insert_canonical(db, batch, plan)?;
        Ok(())
    })();
    let rolled_back = conn.execute("ROLLBACK", []);
    written?;
    rolled_back?;
    Ok(())
}

fn execute(
    db: &Database,
    batch: &SyncBatch,
    sha: &str,
    byte_length: i64,
    plan: &Plan,
) -> Result<Option<TipView>> {
    let conn = db.connection();
    conn.execute("BEGIN IMMEDIATE", [])?;
    let written = write_batch(db, batch, sha, byte_length, plan);
    match written {
        Ok(published) => {
            conn.execute("COMMIT", [])?;
            Ok(published)
        }
        Err(error) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(error)
        }
    }
}

fn write_batch(
    db: &Database,
    batch: &SyncBatch,
    sha: &str,
    byte_length: i64,
    plan: &Plan,
) -> Result<Option<TipView>> {
    let needs_run = plan.publishes();
    let run_id = if needs_run {
        Some(insert_sync_run(db, batch)?)
    } else {
        None
    };
    if needs_run {
        insert_canonical(db, batch, plan)?;
    }
    let now = rfc3339_now();
    for bump in &plan.epoch_bumps {
        db.connection().execute(
            "UPDATE conversations
             SET content_epoch = ?1, content_source = 'sync'
             WHERE id = ?2 AND (content_epoch IS NULL OR content_epoch < ?1)",
            params![bump.epoch, bump.conversation_id],
        )?;
        for message_id in &bump.message_ids {
            db.connection().execute(
                "UPDATE messages
                 SET content_epoch = ?1
                 WHERE id = ?2 AND (content_epoch IS NULL OR content_epoch < ?1)",
                params![bump.epoch, message_id],
            )?;
        }
    }
    for movement in &plan.node_moves {
        let run_id = run_id
            .as_deref()
            .ok_or_else(|| RecallError::msg("current node move requires a published sync run"))?;
        db.connection().execute(
            "UPDATE conversations
             SET current_node_id = ?1, content_epoch = ?2, content_source = 'sync',
                 last_seen_import_run_id = ?3
             WHERE id = ?4",
            params![
                movement.node_id,
                movement.epoch,
                run_id,
                movement.conversation_id
            ],
        )?;
    }
    for conflict in &plan.conflicts {
        db.insert_content_variant(
            &conflict.message_id,
            &conflict.digest,
            Some(&batch.batch_id),
            "sync",
            "conflict",
            &conflict.raw_json,
        )?;
        insert_change(
            db,
            None,
            &batch.batch_id,
            "message",
            &conflict.message_id,
            "conflict",
            &now,
        )?;
    }
    for project in &plan.projects {
        if project.closes_current {
            db.connection().execute(
                "UPDATE project_memberships
                 SET valid_to = ?1
                 WHERE corpus_id = ?2 AND provider_conversation_id = ?3 AND valid_to IS NULL",
                params![
                    project.observed_at,
                    batch.corpus_id,
                    project.conversation_id
                ],
            )?;
        }
        db.connection().execute(
            "INSERT INTO project_memberships
             (corpus_id, provider_conversation_id, provider_project_id, state, batch_id, observed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                batch.corpus_id,
                project.conversation_id,
                project.project_id,
                project.state,
                batch.batch_id,
                project.observed_at,
            ],
        )?;
    }
    record_observations(db, batch, plan)?;
    db.connection().execute(
        "UPDATE corpus_binding SET account_fingerprint = ?1
         WHERE corpus_id = ?2 AND account_fingerprint IS NULL",
        params![batch.account_fingerprint, batch.corpus_id],
    )?;
    let published = if plan.publishes() {
        let run_id = run_id
            .as_deref()
            .ok_or_else(|| RecallError::msg("publish creates a sync run"))?;
        let tip = db.publish_sync_revision(run_id, coverage_of(batch))?;
        for message in &plan.messages {
            insert_change(
                db,
                Some(tip.revision),
                &batch.batch_id,
                "message",
                &message.message.provider_id,
                "added",
                &now,
            )?;
        }
        for project in plan.projects.iter().filter(|project| project.publishes) {
            insert_change(
                db,
                Some(tip.revision),
                &batch.batch_id,
                "project",
                &project.conversation_id,
                "membership",
                &now,
            )?;
        }
        Some(tip_view(&tip))
    } else {
        None
    };
    let status = if published.is_some() {
        "applied"
    } else {
        "noop"
    };
    db.connection().execute(
        "INSERT INTO source_batches
         (batch_id, corpus_id, account_fingerprint, sha256, byte_length, schema, source,
          captured_at, scope, coverage, status, received_at, applied_revision)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            batch.batch_id,
            batch.corpus_id,
            batch.account_fingerprint,
            sha,
            byte_length,
            crate::import::sync::SYNC_SCHEMA,
            batch.source,
            batch.captured_at,
            batch.scope,
            batch.coverage,
            status,
            now,
            published.as_ref().map(|tip| tip.revision),
        ],
    )?;
    Ok(published)
}

fn insert_canonical(db: &Database, batch: &SyncBatch, plan: &Plan) -> Result<()> {
    let run_id = format!("sync:{}", batch.batch_id);
    let conversations: HashMap<&str, &crate::import::sync::SyncConversation> = batch
        .conversations
        .iter()
        .map(|conversation| (conversation.provider_id.as_str(), conversation))
        .collect();
    for conversation_id in &plan.conversations {
        let conversation = conversations
            .get(conversation_id.as_str())
            .ok_or_else(|| RecallError::msg("missing conversation in batch"))?;
        let current = conversation.current_node_id.clone();
        db.connection().execute(
            "INSERT INTO conversations
             (id, title, create_time, update_time, current_node_id, default_model_slug,
              is_archived, is_starred, source_relative_path, last_seen_import_run_id, is_active,
              raw_json, content_source, content_epoch)
             VALUES (?1, NULL, NULL, ?2, ?3, NULL, 0, 0, 'recallengine-sync/v1', ?4, 1, ?5, 'sync', ?6)",
            params![
                conversation.provider_id,
                conversation.observed_epoch,
                current,
                run_id,
                conversation.raw_json,
                conversation.observed_epoch,
            ],
        )?;
    }
    for node in ordered_nodes(plan) {
        db.connection().execute(
            "INSERT INTO nodes
             (id, conversation_id, parent_id, has_message, source_relative_path,
              last_seen_import_run_id, is_active, raw_json)
             VALUES (?1, ?2, ?3, ?4, 'recallengine-sync/v1', ?5, 1, ?6)",
            params![
                node.id,
                node.conversation_id,
                node.parent_id,
                i32::from(
                    plan.messages
                        .iter()
                        .any(|message| message.node_id == node.id)
                ),
                run_id,
                node.raw_json,
            ],
        )?;
    }
    let mut next_ic: i64 =
        db.connection()
            .query_row("SELECT COALESCE(MAX(ic), 0) FROM messages", [], |row| {
                row.get(0)
            })?;
    for message in &plan.messages {
        next_ic += 1;
        let timestamp = message
            .message
            .create_time
            .and_then(|epoch| OffsetDateTime::from_unix_timestamp(epoch as i64).ok())
            .and_then(|time| time.format(&Rfc3339).ok());
        db.connection().execute(
            "INSERT INTO messages
             (id, ic, node_id, conversation_id, role, author_name, create_time, create_time_raw,
              timestamp, source_shard_index, source_node_order, model_slug, content_type,
              source_relative_path, last_seen_import_run_id, is_active, raw_json,
              content_digest, content_source, content_epoch)
             VALUES (?1,?2,?3,?4,?5,NULL,?6,?6,?7,0,?8,NULL,'text','recallengine-sync/v1',?9,1,?10,?11,'sync',?12)",
            params![
                message.message.provider_id,
                next_ic,
                message.node_id,
                message.conversation_id,
                message.message.role,
                message.message.create_time,
                timestamp,
                message.order,
                run_id,
                message.message.raw_json,
                message.message.digest,
                message.observed_epoch,
            ],
        )?;
        db.connection().execute(
            "INSERT INTO content_blocks (id, message_id, ordinal, kind, text_content, json_content)
             VALUES (?1, ?2, 0, 'text', ?3, ?4)",
            params![
                format!("{}:0", message.message.provider_id),
                message.message.provider_id,
                plain_text(&message.message.content),
                message.message.content.to_string(),
            ],
        )?;
    }
    Ok(())
}

fn ordered_nodes(plan: &Plan) -> Vec<&PlannedNode> {
    let mut pending: Vec<&PlannedNode> = plan.nodes.iter().collect();
    let mut ready = HashSet::new();
    let mut ordered = Vec::new();
    while !pending.is_empty() {
        let before = pending.len();
        let mut rest = Vec::new();
        for node in pending {
            let parent_ready = node
                .parent_id
                .as_ref()
                .map(|parent| {
                    ready.contains(parent)
                        || !plan.nodes.iter().any(|candidate| candidate.id == *parent)
                })
                .unwrap_or(true);
            if parent_ready {
                ready.insert(node.id.clone());
                ordered.push(node);
            } else {
                rest.push(node);
            }
        }
        if rest.len() == before {
            ordered.extend(rest);
            break;
        }
        pending = rest;
    }
    ordered
}

fn insert_sync_run(db: &Database, batch: &SyncBatch) -> Result<String> {
    let id = format!("sync:{}", batch.batch_id);
    let now = rfc3339_now();
    db.connection().execute(
        "INSERT INTO import_runs
         (id, source_root, started_at, completed_at, status, strict_mode)
         VALUES (?1, ?2, ?3, ?3, 'completed', 0)",
        params![id, format!("sync://{}", batch.corpus_id), now],
    )?;
    Ok(id)
}

fn record_observations(db: &Database, batch: &SyncBatch, plan: &Plan) -> Result<()> {
    for conversation in &batch.conversations {
        for node in &conversation.nodes {
            let Some(message) = &node.message else {
                continue;
            };
            let note = if message.quarantine.is_some() {
                "quarantine"
            } else if plan
                .messages
                .iter()
                .any(|planned| planned.message.provider_id == message.provider_id)
            {
                "added"
            } else if plan
                .conflicts
                .iter()
                .any(|conflict| conflict.message_id == message.provider_id)
            {
                "conflict"
            } else {
                "evidence"
            };
            db.connection().execute(
                "INSERT INTO observations
                 (batch_id, corpus_id, entity_kind, entity_id, digest, observed_at, note)
                 VALUES (?1, ?2, 'message', ?3, ?4, ?5, ?6)",
                params![
                    batch.batch_id,
                    batch.corpus_id,
                    message.provider_id,
                    message.digest,
                    conversation.observed_at,
                    note,
                ],
            )?;
        }
    }
    Ok(())
}

fn insert_change(
    db: &Database,
    revision: Option<i64>,
    batch_id: &str,
    entity_kind: &str,
    entity_id: &str,
    change_kind: &str,
    created_at: &str,
) -> Result<()> {
    db.connection().execute(
        "INSERT INTO change_log
         (revision, batch_id, entity_kind, entity_id, change_kind, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            revision,
            batch_id,
            entity_kind,
            entity_id,
            change_kind,
            created_at
        ],
    )?;
    Ok(())
}

fn coverage_of(batch: &SyncBatch) -> &'static str {
    if batch.coverage == "full" {
        "full_observed_graph"
    } else {
        "partial_graph"
    }
}

fn report_from_plan(
    action: &'static str,
    tip: &Option<CanonicalTip>,
    published: Option<TipView>,
    mutated: bool,
    plan: &Plan,
) -> SyncReport {
    let mut issues: Vec<String> = plan
        .quarantined
        .iter()
        .map(|id| format!("ambiguous_date:{id}"))
        .collect();
    if let Some(code) = plan.fatal {
        issues.push(code.to_string());
    }
    SyncReport {
        schema: REPORT_SCHEMA,
        action,
        ok: plan.fatal.is_none(),
        code: plan.fatal.map(str::to_string),
        tip: tip.as_ref().map(tip_view),
        published,
        mutated: mutated && plan.fatal.is_none(),
        would_publish: plan.publishes(),
        preserved_message_ids: plan.preserved_message_ids.clone(),
        conflicts: plan
            .conflicts
            .iter()
            .map(|conflict| conflict.message_id.clone())
            .collect(),
        new_message_ids: plan
            .messages
            .iter()
            .map(|message| message.message.provider_id.clone())
            .collect(),
        issues,
    }
}

fn empty_report(
    action: &'static str,
    ok: bool,
    code: Option<String>,
    tip: &Option<CanonicalTip>,
    issues: Vec<String>,
) -> SyncReport {
    SyncReport {
        schema: REPORT_SCHEMA,
        action,
        ok,
        code,
        tip: tip.as_ref().map(tip_view),
        published: None,
        mutated: false,
        would_publish: false,
        preserved_message_ids: Vec::new(),
        conflicts: Vec::new(),
        new_message_ids: Vec::new(),
        issues,
    }
}

fn tip_view(tip: &CanonicalTip) -> TipView {
    TipView {
        revision: tip.revision,
        generation: tip.generation,
        minor: tip.minor,
        label: tip.label(),
        coverage: tip.coverage.clone(),
    }
}

fn rfc3339_now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}
