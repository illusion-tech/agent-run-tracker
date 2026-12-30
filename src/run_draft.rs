//! Local disposition commands always name their destination explicitly.
use super::{
    CliError, GlobalOpts, WriteError, canonical_root, check_dataset, repo_key, repos_dir,
    run_data_root,
};
use agent_run_tracker::write::drafts::{self, Action, Summary, TransitionError};
pub(super) use drafts::Disposition;
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub(super) struct Release {
    #[arg(long, value_name = "RUN_ID")]
    expect_run: String,
    #[arg(long)]
    expect_selection: Option<String>,
}

fn error(err: WriteError) -> CliError {
    let code = err.message();
    if code.starts_with("draft_")
        || code.starts_with("invalid_draft")
        || matches!(
            code,
            "run_is_draft" | "no_active_run" | "active_run_mismatch" | "handoff_pending"
        )
    {
        let fields = json!({"code": code});
        CliError::Detailed(err, fields)
    } else {
        err.into()
    }
}

fn destination(cwd: &Path, cli: &GlobalOpts) -> Result<(PathBuf, String), CliError> {
    let (Some(data), Some(repo)) = (&cli.data_repo, &cli.repo) else {
        return Err(error(WriteError::Validation(
            "draft_destination_required".into(),
        )));
    };
    let root = canonical_root(&run_data_root(cwd, data)?)?;
    let repo = repo_key(&repos_dir(&root), repo)?;
    check_dataset(&root, &repo, &[])?;
    Ok((root, repo))
}

fn display(cli: &GlobalOpts, row: &Summary) {
    let disposition = match row.disposition {
        Disposition::Shelved => "draft-shelved",
        Disposition::Abandoned => "draft-abandoned",
    };
    println!(
        "{}  {}  {}",
        row.run_id,
        row.year_month,
        cli.lang.text(disposition)
    );
    println!(
        "{}",
        msg!(
            cli.lang,
            "draft-counts",
            records = row.records,
            commits = row.commits,
            requests = row.requests,
            imports = row.pending_imports,
            pending = row.pending_requests,
            tools = row.pending_tools
        )
    );
    if let Some(task) = &row.resume_task {
        cli.lang.field("tasks", 9, task);
    }
    println!("--expect-selection {}", row.selection);
}

pub(super) fn list(cwd: &Path, cli: &GlobalOpts) -> Result<(), CliError> {
    let (root, repo) = destination(cwd, cli)?;
    let rows = drafts::list(cwd, &root, &repo).map_err(error)?;
    if cli.json {
        println!("{}", json!({"drafts": rows}));
    } else if rows.is_empty() {
        println!("{}", cli.lang.text("no-drafts"));
    } else {
        for row in &rows {
            display(cli, row);
        }
    }
    Ok(())
}

pub(super) fn release(
    cwd: &Path,
    cli: &GlobalOpts,
    args: Release,
    disposition: Disposition,
) -> Result<(), CliError> {
    apply(
        cwd,
        cli,
        &args.expect_run,
        Action::Release(disposition),
        args.expect_selection.as_deref(),
    )
}

pub(super) fn resume(
    cwd: &Path,
    cli: &GlobalOpts,
    id: &str,
    task: &str,
    expected: Option<&str>,
) -> Result<(), CliError> {
    apply(cwd, cli, id, Action::Resume(task), expected)
}

fn apply(
    cwd: &Path,
    cli: &GlobalOpts,
    id: &str,
    action: Action<'_>,
    expected: Option<&str>,
) -> Result<(), CliError> {
    let (root, repo) = destination(cwd, cli)?;
    let row =
        drafts::transition(cwd, &root, &repo, id, action, expected).map_err(|err| match err {
            TransitionError::Write(err) => error(err),
            TransitionError::Confirmation { code, error, steps } => {
                let operation = match action {
                    Action::Release(Disposition::Shelved) => "shelve",
                    Action::Release(Disposition::Abandoned) => "abandon",
                    Action::Resume(_) => "resume",
                };
                if cli.json {
                    CliError::Detailed(
                        error,
                        json!({
                            "code":code, "run_id":id, "operation":operation,
                            "outcome":steps.outcome(), "steps":steps
                        }),
                    )
                } else {
                    let message = msg!(
                        cli.lang,
                        "draft-write-stopped",
                        id = id,
                        code = code,
                        reason = cli.lang.diagnostic(error.message())
                    );
                    match error {
                        WriteError::Runtime(_) => CliError::Runtime(message),
                        WriteError::Validation(_) => CliError::Validation(message),
                    }
                }
            }
            TransitionError::InterruptedStart(found) if cli.json => CliError::Detailed(
                WriteError::Runtime("interrupted_start".into()),
                json!({"code":"interrupted_start","interrupted_start": found}),
            ),
            TransitionError::InterruptedStart(found) => {
                CliError::Runtime(super::interrupted_start_text(cli.lang, &found))
            }
        })?;
    let preview = expected.is_none();
    let resume = matches!(action, Action::Resume(_));
    if cli.json {
        let mut result = json!(row);
        result["ok"] = json!(true);
        result["preview"] = json!(preview);
        result["released"] = json!(!preview && !resume);
        result["resumed"] = json!(!preview && resume);
        println!("{result}");
    } else if !cli.quiet {
        let key = if preview {
            "draft-preview"
        } else if resume {
            "draft-resumed"
        } else {
            "draft-released"
        };
        println!("{}", cli.lang.text(key));
        display(cli, &row);
    }
    Ok(())
}
