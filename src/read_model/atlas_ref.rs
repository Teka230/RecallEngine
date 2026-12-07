use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::error::{RecallError, Result};

pub const ATLAS_REF_SCHEMA: &str = "atlas-ref/v1";

#[derive(Debug, Clone)]
pub struct AtlasRefQuery {
    pub message_id: Option<String>,
    pub ic: Option<i64>,
    pub conversation_id: Option<String>,
    pub virtual_project_id: Option<String>,
    pub revision: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AtlasRefStatus {
    Exact,
    Mismatch,
    Inactive,
    Unresolved,
    RevisionMismatch,
    NoRevision,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct AtlasRefDocument {
    pub schema: &'static str,
    pub corpus_id: Option<String>,
    pub revision: Option<RevisionView>,
    pub status: AtlasRefStatus,
    pub requested: RequestedView,
    pub message: Option<MessageFact>,
    pub candidates: Vec<Candidate>,
    pub graph_path: Vec<String>,
    pub graph_truncated: bool,
    pub project: Option<ProjectView>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct RevisionView {
    pub revision: i64,
    pub generation: i64,
    pub minor: i64,
    pub label: String,
    pub coverage: String,
    pub pinned: Option<i64>,
    pub matches_pin: bool,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct RequestedView {
    pub message_id: Option<String>,
    pub ic: Option<i64>,
    pub conversation_id: Option<String>,
    pub virtual_project_id: Option<String>,
    pub revision: Option<i64>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MessageFact {
    pub message_id: String,
    pub ic: i64,
    pub conversation_id: String,
    pub node_id: String,
    pub active: bool,
    pub role: String,
    pub text: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Candidate {
    pub source: &'static str,
    pub message_id: String,
    pub ic: i64,
    pub conversation_id: String,
    pub active: bool,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct ProjectView {
    pub native: NativeProject,
    pub virtual_project: Option<VirtualProject>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct NativeProject {
    pub state: &'static str,
    pub provider_project_id: Option<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct VirtualProject {
    pub id: String,
}

struct MessageRow {
    message_id: String,
    ic: i64,
    conversation_id: String,
    node_id: String,
    active: bool,
    role: String,
    text: String,
}

pub fn resolve(conn: &Connection, query: &AtlasRefQuery) -> Result<AtlasRefDocument> {
    validate(query)?;
    let requested = requested_view(query);
    let corpus_id = read_corpus(conn)?;
    let Some(tip) = read_tip(conn)? else {
        return Ok(closed(
            corpus_id,
            None,
            AtlasRefStatus::NoRevision,
            requested,
        ));
    };
    if query.revision.is_some_and(|pin| pin != tip.revision) {
        return Ok(closed(
            corpus_id,
            Some(revision_view(&tip, query.revision, false)),
            AtlasRefStatus::RevisionMismatch,
            requested,
        ));
    }
    let by_id = match query.message_id.as_deref() {
        Some(id) => message_by_id(conn, id)?,
        None => None,
    };
    let by_ic = match query.ic {
        Some(ic) => message_by_ic(conn, ic)?,
        None => None,
    };
    let revision = Some(revision_view(&tip, query.revision, true));
    classify(conn, corpus_id, revision, requested, query, by_id, by_ic)
}

fn classify(
    conn: &Connection,
    corpus_id: Option<String>,
    revision: Option<RevisionView>,
    requested: RequestedView,
    query: &AtlasRefQuery,
    by_id: Option<MessageRow>,
    by_ic: Option<MessageRow>,
) -> Result<AtlasRefDocument> {
    let virtual_project = query
        .virtual_project_id
        .clone()
        .map(|id| VirtualProject { id });
    match (by_id, by_ic) {
        (None, None) => {
            let conversation = query.conversation_id.as_deref();
            Ok(document(
                corpus_id,
                revision,
                requested,
                Body {
                    status: AtlasRefStatus::Unresolved,
                    message: None,
                    candidates: Vec::new(),
                    graph_path: Vec::new(),
                    graph_truncated: false,
                    project: Some(project(conn, conversation, virtual_project)?),
                },
            ))
        }
        (Some(row), None) | (None, Some(row)) => single(
            conn,
            corpus_id,
            revision,
            requested,
            query,
            row,
            virtual_project,
        ),
        (Some(id_row), Some(ic_row)) if id_row.message_id == ic_row.message_id => single(
            conn,
            corpus_id,
            revision,
            requested,
            query,
            id_row,
            virtual_project,
        ),
        (Some(id_row), Some(ic_row)) => Ok(document(
            corpus_id,
            revision,
            requested,
            Body {
                status: AtlasRefStatus::Mismatch,
                message: None,
                candidates: vec![candidate("message_id", &id_row), candidate("ic", &ic_row)],
                graph_path: Vec::new(),
                graph_truncated: false,
                project: Some(ProjectView {
                    native: NativeProject {
                        state: "unattested",
                        provider_project_id: None,
                    },
                    virtual_project,
                }),
            },
        )),
    }
}

fn single(
    conn: &Connection,
    corpus_id: Option<String>,
    revision: Option<RevisionView>,
    requested: RequestedView,
    query: &AtlasRefQuery,
    row: MessageRow,
    virtual_project: Option<VirtualProject>,
) -> Result<AtlasRefDocument> {
    let conversation_mismatch = query
        .conversation_id
        .as_ref()
        .is_some_and(|id| id != &row.conversation_id);
    let status = if conversation_mismatch {
        AtlasRefStatus::Mismatch
    } else if row.active {
        AtlasRefStatus::Exact
    } else {
        AtlasRefStatus::Inactive
    };
    let (graph_path, graph_truncated) = graph_path(conn, &row.node_id)?;
    let fact = MessageFact {
        message_id: row.message_id,
        ic: row.ic,
        conversation_id: row.conversation_id.clone(),
        node_id: row.node_id,
        active: row.active,
        role: row.role,
        text: row.text,
    };
    Ok(document(
        corpus_id,
        revision,
        requested,
        Body {
            status,
            message: Some(fact),
            candidates: Vec::new(),
            graph_path,
            graph_truncated,
            project: Some(project(conn, Some(&row.conversation_id), virtual_project)?),
        },
    ))
}

fn project(
    conn: &Connection,
    conversation_id: Option<&str>,
    virtual_project: Option<VirtualProject>,
) -> Result<ProjectView> {
    Ok(ProjectView {
        native: native_membership(conn, conversation_id)?,
        virtual_project,
    })
}

fn native_membership(conn: &Connection, conversation_id: Option<&str>) -> Result<NativeProject> {
    let Some(conversation_id) = conversation_id else {
        return Ok(NativeProject {
            state: "unattested",
            provider_project_id: None,
        });
    };
    if !table_exists(conn, "project_memberships")? {
        return Ok(NativeProject {
            state: "unattested",
            provider_project_id: None,
        });
    }
    let row = conn
        .query_row(
            "SELECT provider_project_id, state FROM project_memberships
             WHERE provider_conversation_id = ?1 AND valid_to IS NULL
             ORDER BY id DESC LIMIT 1",
            [conversation_id],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((project_id, state)) = row else {
        return Ok(NativeProject {
            state: "unattested",
            provider_project_id: None,
        });
    };
    if state == "known" && project_id.is_some() {
        Ok(NativeProject {
            state: "known",
            provider_project_id: project_id,
        })
    } else {
        Ok(NativeProject {
            state: "unknown",
            provider_project_id: None,
        })
    }
}

fn graph_path(conn: &Connection, start: &str) -> Result<(Vec<String>, bool)> {
    let mut path = Vec::new();
    let mut current = Some(start.to_string());
    let mut seen = std::collections::BTreeSet::new();
    let mut truncated = false;
    while let Some(id) = current.take() {
        if !seen.insert(id.clone()) || path.len() == 256 {
            truncated = true;
            break;
        }
        let parent = conn
            .query_row("SELECT parent_id FROM nodes WHERE id = ?1", [&id], |row| {
                row.get::<_, Option<String>>(0)
            })
            .optional()?;
        let Some(parent) = parent else {
            truncated = true;
            break;
        };
        path.push(id);
        current = parent.filter(|value| !value.is_empty());
    }
    path.reverse();
    Ok((path, truncated))
}

fn message_by_id(conn: &Connection, id: &str) -> Result<Option<MessageRow>> {
    conn.query_row(
        &format!("{MESSAGE_SELECT} WHERE m.id = ?1"),
        [id],
        map_message,
    )
    .optional()
    .map_err(Into::into)
}

fn message_by_ic(conn: &Connection, ic: i64) -> Result<Option<MessageRow>> {
    conn.query_row(
        &format!("{MESSAGE_SELECT} WHERE m.ic = ?1"),
        [ic],
        map_message,
    )
    .optional()
    .map_err(Into::into)
}

fn map_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<MessageRow> {
    Ok(MessageRow {
        message_id: row.get(0)?,
        ic: row.get(1)?,
        conversation_id: row.get(2)?,
        node_id: row.get(3)?,
        active: row.get::<_, i64>(4)? == 1,
        role: row.get(5)?,
        text: row.get(6)?,
    })
}

const MESSAGE_SELECT: &str = "SELECT m.id, m.ic, m.conversation_id, m.node_id, m.is_active,
        COALESCE(m.role, 'unknown'),
        COALESCE((SELECT GROUP_CONCAT(text_content, char(10)) FROM (
            SELECT cb.text_content FROM content_blocks cb
            WHERE cb.message_id = m.id ORDER BY cb.ordinal
        )), '')
     FROM messages m";

struct TipRow {
    revision: i64,
    generation: i64,
    minor: i64,
    coverage: String,
}

fn read_tip(conn: &Connection) -> Result<Option<TipRow>> {
    if !table_exists(conn, "canonical_revisions")? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT revision, generation, minor, coverage FROM canonical_revisions
         ORDER BY revision DESC LIMIT 1",
        [],
        |row| {
            Ok(TipRow {
                revision: row.get(0)?,
                generation: row.get(1)?,
                minor: row.get(2)?,
                coverage: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn read_corpus(conn: &Connection) -> Result<Option<String>> {
    if !table_exists(conn, "corpus_binding")? {
        return Ok(None);
    }
    conn.query_row("SELECT corpus_id FROM corpus_binding LIMIT 1", [], |row| {
        row.get(0)
    })
    .optional()
    .map_err(Into::into)
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    let exists: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )?;
    Ok(exists == 1)
}

fn revision_view(tip: &TipRow, pinned: Option<i64>, matches_pin: bool) -> RevisionView {
    RevisionView {
        revision: tip.revision,
        generation: tip.generation,
        minor: tip.minor,
        label: format!("V{}.{}", tip.generation, tip.minor),
        coverage: tip.coverage.clone(),
        pinned,
        matches_pin,
    }
}

fn requested_view(query: &AtlasRefQuery) -> RequestedView {
    RequestedView {
        message_id: query.message_id.clone(),
        ic: query.ic,
        conversation_id: query.conversation_id.clone(),
        virtual_project_id: query.virtual_project_id.clone(),
        revision: query.revision,
    }
}

fn candidate(source: &'static str, row: &MessageRow) -> Candidate {
    Candidate {
        source,
        message_id: row.message_id.clone(),
        ic: row.ic,
        conversation_id: row.conversation_id.clone(),
        active: row.active,
    }
}

struct Body {
    status: AtlasRefStatus,
    message: Option<MessageFact>,
    candidates: Vec<Candidate>,
    graph_path: Vec<String>,
    graph_truncated: bool,
    project: Option<ProjectView>,
}

fn closed(
    corpus_id: Option<String>,
    revision: Option<RevisionView>,
    status: AtlasRefStatus,
    requested: RequestedView,
) -> AtlasRefDocument {
    document(
        corpus_id,
        revision,
        requested,
        Body {
            status,
            message: None,
            candidates: Vec::new(),
            graph_path: Vec::new(),
            graph_truncated: false,
            project: None,
        },
    )
}

fn document(
    corpus_id: Option<String>,
    revision: Option<RevisionView>,
    requested: RequestedView,
    body: Body,
) -> AtlasRefDocument {
    AtlasRefDocument {
        schema: ATLAS_REF_SCHEMA,
        corpus_id,
        revision,
        status: body.status,
        requested,
        message: body.message,
        candidates: body.candidates,
        graph_path: body.graph_path,
        graph_truncated: body.graph_truncated,
        project: body.project,
    }
}

fn validate(query: &AtlasRefQuery) -> Result<()> {
    if query.message_id.is_none() && query.ic.is_none() {
        return Err(RecallError::msg("a message id or an IC is required"));
    }
    if query.ic.is_some_and(|ic| ic <= 0) {
        return Err(RecallError::msg("ic must be positive"));
    }
    for (name, value) in [
        ("message_id", query.message_id.as_deref()),
        ("conversation_id", query.conversation_id.as_deref()),
    ] {
        if value.is_some_and(|item| item.is_empty() || item.len() > 256) {
            return Err(RecallError::msg(format!("{name} is empty or too long")));
        }
    }
    if let Some(id) = query.virtual_project_id.as_deref() {
        let valid = !id.is_empty()
            && id.len() <= 128
            && id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
        if !valid {
            return Err(RecallError::msg(
                "virtual project id must be a short identifier",
            ));
        }
    }
    Ok(())
}
