pub mod atlas_ref;
pub mod browse;
pub mod export;
pub mod import;
pub(crate) mod read_api_v1;
pub mod search;
pub mod serve;
pub mod show;
pub mod stats;
pub mod sync;
pub mod verify;
pub mod web_ui;

use crate::cli::{
    Cli, Commands, ExportTarget, ImportTarget, LegacyBranchMode, RefCommand, SyncCommand,
};
use crate::error::Result;

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Commands::Import { target } => match target {
            ImportTarget::Chatgpt {
                source,
                db,
                assets,
                assets_dir,
                strict,
                seed_legacy_ic,
            } => import::run_chatgpt_import(source, db, assets, assets_dir, strict, seed_legacy_ic),
        },
        Commands::Verify { db } => verify::run(db),
        Commands::Stats { db, json } => stats::run(db, json),
        Commands::Show {
            db,
            ic,
            message_id,
            reference,
            before,
            after,
            scope,
            json,
        } => {
            let target = if let Some(ic) = ic {
                show::MessageTarget::Ic(ic)
            } else if let Some(message_id) = message_id {
                show::MessageTarget::MessageId(message_id)
            } else if let Some(reference) = reference {
                show::MessageTarget::Reference(reference)
            } else {
                return Err(crate::error::RecallError::msg(
                    "one of --ic, --message-id or --reference is required",
                ));
            };
            show::run(show::ShowOptions {
                db_path: db,
                target,
                before,
                after,
                scope,
                as_json: json,
            })
        }
        Commands::Browse {
            db,
            ic,
            conversation,
        } => browse::run(db, ic, conversation),
        Commands::Tools { db } => export::tools::run(db),
        Commands::Serve {
            db,
            assets_dir,
            host,
            port,
            allow_remote,
        } => web_ui::run(db, assets_dir, host, port, allow_remote),
        Commands::Export { target } => match target {
            ExportTarget::LegacySqlite {
                db,
                output,
                branch_mode,
            } => {
                let out =
                    output.unwrap_or_else(|| db.parent().unwrap().join("exports/legacy.sqlite"));
                let scope = match branch_mode {
                    LegacyBranchMode::AllActive => {
                        crate::export::legacy::LegacyExportScope::AllActive
                    }
                    LegacyBranchMode::Current => {
                        crate::export::legacy::LegacyExportScope::CurrentThread
                    }
                };
                export::legacy_sqlite::run_legacy_sqlite(db, out, scope)
            }
            ExportTarget::Markdown { db, ic, out } => {
                let out = out.unwrap_or_else(|| db.parent().unwrap().join("exports/markdown"));
                export::markdown::run_markdown(db, ic, out)
            }
            ExportTarget::Bundle {
                db,
                out,
                profile,
                format,
                force,
            } => {
                let out = out
                    .unwrap_or_else(|| db.parent().unwrap().join(format!("exports/{}", profile)));
                export::bundles::run_bundle(db, out, profile, format, force)
            }
        },
        Commands::Ref { action } => match action {
            RefCommand::Resolve {
                db,
                message_id,
                ic,
                conversation_id,
                virtual_project,
                revision,
            } => atlas_ref::run_resolve(
                db,
                message_id,
                ic,
                conversation_id,
                virtual_project,
                revision,
            ),
        },
        Commands::Sync { action } => match action {
            SyncCommand::Bind {
                db,
                corpus,
                generation,
                account,
            } => sync::run_bind(db, corpus, generation, account),
            SyncCommand::Inspect { file, db } => sync::run_inspect(file, db),
            SyncCommand::Apply { file, db } => sync::run_apply(file, db),
        },
        Commands::Search {
            db,
            query,
            syntax,
            count_mode,
            role,
            ic_min,
            ic_max,
            date_min,
            date_max,
            limit,
            offset,
            json,
        } => search::run_search(
            db, query, syntax, count_mode, role, ic_min, ic_max, date_min, date_max, limit, offset,
            json,
        ),
    }
}
