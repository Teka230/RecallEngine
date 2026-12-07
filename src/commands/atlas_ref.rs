use std::path::PathBuf;

use crate::error::Result;
use crate::read_model::atlas_ref::AtlasRefQuery;
use crate::read_model::ReadRepository;

pub fn run_resolve(
    db: PathBuf,
    message_id: Option<String>,
    ic: Option<i64>,
    conversation_id: Option<String>,
    virtual_project: Option<String>,
    revision: Option<i64>,
) -> Result<()> {
    let repository = ReadRepository::open_read_only(&db)?;
    let document = repository.resolve_atlas_ref(&AtlasRefQuery {
        message_id,
        ic,
        conversation_id,
        virtual_project_id: virtual_project,
        revision,
    })?;
    println!("{}", serde_json::to_string_pretty(&document)?);
    Ok(())
}
