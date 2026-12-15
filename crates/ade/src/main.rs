mod decision_cli;
mod face;
mod media;
mod model;
mod overview;
mod report;
mod store;
mod wire;
mod write;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};
use store::{
    comments::{self, Add, Anchor, Kind, Prompt, Update},
    log,
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Store directory (default: ~/.local/share/ade).
    #[arg(long, env = "ADE_STORE", global = true)]
    store: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Parse a report and print the publish gate diagnostics.
    Check {
        file: PathBuf,
        /// Named local assets for `asset:<id>` references: `id=path` (repeatable).
        #[arg(long = "asset")]
        assets: Vec<String>,
    },
    /// Recalculate `::table` formula cells in place or to an output file.
    Recalc {
        file: PathBuf,
        /// Write recalculated Markdown to this path instead of stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        /// Update the input file in place.
        #[arg(short = 'i', long, conflicts_with = "output")]
        in_place: bool,
    },
    /// Deterministically normalize Markdown syntax (tables, bullets, headings, emphasis).
    Tidy {
        file: PathBuf,
        /// Write normalized Markdown to this path instead of stdout.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        /// Update the input file in place.
        #[arg(short = 'i', long, conflicts_with = "output")]
        in_place: bool,
    },
    /// Fill `::form` answers without modifying the published report body.
    Fill {
        id: String,
        /// Field assignments as `name=value` (`name=` clears the field).
        entries: Vec<String>,
        /// Mark the form as submitted and print JSON state.
        #[arg(long)]
        submit: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read current `::form` answers for an artifact.
    Form {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Publish a version of a report.
    Publish {
        file: PathBuf,
        #[arg(long)]
        model: Option<String>,
        /// Republish as this artifact (default: look up the canonical input path).
        #[arg(long)]
        id: Option<String>,
        /// Refuse when another report was published from this path.
        #[arg(long, conflicts_with = "id")]
        new: bool,
        /// Bundle named local image/SVG assets for `asset:<id>` references: `id=path` (repeatable).
        #[arg(long = "asset")]
        assets: Vec<String>,
    },
    /// Have the writer model turn material into a draft, and print it with the command that publishes it.
    Write {
        /// Files with the facts; '-' reads notes from stdin.
        #[arg(required_unless_present = "guide")]
        material: Vec<PathBuf>,
        /// New draft file for the report; later edits are published from it.
        #[arg(long, required_unless_present = "guide")]
        to: Option<PathBuf>,
        /// Pi model as provider/model:thinking.
        #[arg(long, env = "ADE_WRITER", default_value = write::WRITER)]
        writer: String,
        /// Print the guide the writer follows, for writing a report by hand.
        #[arg(long, conflicts_with_all = ["material", "to"])]
        guide: bool,
    },
    /// List all Live artifacts and one keyset page of Ended artifacts.
    List {
        /// Comma-separated addr@created_ms keys; use machine/addr@created_ms for a remote author.
        #[arg(long, default_value = "")]
        live: String,
        #[arg(long)]
        scope: Option<PathBuf>,
        #[arg(long)]
        filter: Option<String>,
        /// Page reports that need a decision or have an ask, regardless of author activity.
        #[arg(long)]
        my_turn: bool,
        #[arg(long)]
        after: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Read the latest published revision.
    View {
        id: String,
        /// Materialize report media in this directory.
        #[arg(long)]
        cache: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Open a stored asset in the system default application.
    Open {
        id: String,
        #[arg(long)]
        asset: String,
    },
    /// Add and manage pins or whole-report feedback.
    #[command(subcommand)]
    Comment(CommentAction),
    /// List and answer published decisions, or deliver submitted forms.
    Decision(decision_cli::Command),
    /// Record and read decisions, questions, and publication history.
    #[command(subcommand)]
    Log(LogAction),
    /// Coordinate local delivery across viewers.
    #[command(subcommand)]
    Deliver(DeliveryAction),
    /// Mark the displayed revision as viewed on this machine.
    Seen {
        id: String,
        #[arg(long)]
        version: u64,
    },
    /// Move the selected revision to the end on this machine, or restore its priority.
    Confirm {
        id: String,
        #[arg(long)]
        version: u64,
        #[arg(long)]
        undo: bool,
    },
    /// Permanently remove a stored report and its history, not external drafts.
    Delete {
        id: String,
        #[arg(long)]
        version: u64,
        #[arg(long, required = true)]
        yes: bool,
    },
    /// Count artifacts with an unseen current revision.
    Count {
        #[arg(long, required = true)]
        unseen: bool,
    },
    /// Print the report header, headings, and their block IDs.
    Outline { id: String },
    /// Print the report source, print one block, or create a tracked draft.
    Read {
        id: String,
        #[arg(long)]
        block: Option<String>,
        /// Create a new draft at this path with the latest revision as its base.
        #[arg(long, conflicts_with = "block")]
        to: Option<PathBuf>,
    },
    /// Print feedback and pinned requests for the authoring agent.
    Comments {
        id: String,
        #[arg(long)]
        open: bool,
    },
    /// Publish a replacement for exactly one block (read '-' from stdin).
    Patch {
        id: String,
        #[arg(long)]
        block: String,
        /// Version from which the replacement was prepared.
        #[arg(long)]
        version: u64,
        /// Comment thread that asked for the change; needs --reply.
        #[arg(long, requires = "reply")]
        reply_to: Option<String>,
        /// Reply to save on that thread once the patch is published.
        #[arg(long, requires = "reply_to", allow_hyphen_values = true)]
        reply: Option<String>,
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum CommentAction {
    /// Add a comment and print its ID. With --block, defaults to pin; otherwise feedback.
    Add {
        id: String,
        #[arg(long)]
        kind: Option<Kind>,
        #[arg(long)]
        block: Option<String>,
        /// Version observed by the viewer; a changed version rejects the pin.
        #[arg(long, requires = "block")]
        version: Option<u64>,
        /// Zero-based row in the typed block's full view; its quote is captured automatically.
        #[arg(long, requires_all = ["block", "version"], conflicts_with = "quote")]
        row: Option<usize>,
        /// Exact quote from the prose block's `view` Markdown (`md`).
        #[arg(long, requires = "block")]
        quote: Option<String>,
        /// UTF-16 offset in the block's `md` (inclusive).
        #[arg(long, requires_all = ["quote", "end"])]
        start: Option<usize>,
        /// UTF-16 offset in the block's `md` (exclusive).
        #[arg(long, requires_all = ["quote", "start"])]
        end: Option<usize>,
        /// Save a passive passage highlight without requiring a comment body.
        #[arg(long, requires_all = ["block", "quote"], conflicts_with_all = ["prompt", "entry", "switch"])]
        highlight: bool,
        #[arg(long, conflicts_with_all = ["prompt", "switch"], allow_hyphen_values = true)]
        body: Option<String>,
        /// Add a pin or a history question with a preset request.
        #[arg(long, conflicts_with = "switch")]
        prompt: Option<Prompt>,
        /// Attach feedback to a history entry instead of a block.
        #[arg(long, conflicts_with = "block")]
        entry: Option<String>,
        /// Request a different choice (zero-based position in the alternatives).
        #[arg(long, requires = "entry")]
        switch: Option<usize>,
    },
    /// Reply to a comment thread and print the new reply ID.
    Reply {
        id: String,
        #[arg(long, allow_hyphen_values = true)]
        body: String,
        /// Also resolve the thread under the same store lock.
        #[arg(long)]
        resolve: bool,
    },
    /// Resolve a thread and print the new record ID.
    Resolve { id: String },
    /// Reopen a thread and print the new record ID.
    Reopen { id: String },
    /// Delete a thread from the active timeline and print the new record ID.
    Delete { id: String },
    /// Render the exact text of a comment or reply for agent delivery.
    Show {
        id: String,
        #[arg(long, required = true)]
        for_agent: bool,
        /// Include the original author's identity for a newly assigned recipient.
        #[arg(long)]
        alternate_recipient: bool,
    },
}

#[derive(Subcommand)]
enum LogAction {
    /// Record a decision between workable alternatives.
    Choice {
        id: String,
        #[arg(long, allow_hyphen_values = true)]
        what: String,
        #[arg(long, allow_hyphen_values = true)]
        pick: String,
        /// Unchosen alternative and its reason: 'name: reason' (repeatable).
        #[arg(long, allow_hyphen_values = true)]
        over: Vec<String>,
        #[arg(long, allow_hyphen_values = true)]
        why: String,
        #[command(flatten)]
        location: log::Location,
    },
    /// Keep a chat question and the whole answer with the report.
    Qa {
        id: String,
        #[arg(long, allow_hyphen_values = true)]
        question: String,
        /// Markdown answer; '-' reads stdin.
        #[arg(long, allow_hyphen_values = true)]
        answer: String,
        #[command(flatten)]
        location: log::Location,
    },
    /// Hide a history entry without altering history or its threads.
    Hide { id: String },
    /// Read visible history in chronological order.
    List {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Remind this terminal about reports it published, without reading prompts.
    Remind {
        #[arg(long, value_enum)]
        hook: Option<ReminderHook>,
    },
}

#[derive(Clone, clap::ValueEnum)]
enum ReminderHook {
    Claude,
}

fn history_log(path: Option<PathBuf>, action: LogAction) -> Result<()> {
    if let LogAction::Remind { hook } = action {
        if let Some(note) = store_path(path).ok().as_deref().and_then(log::remind) {
            if let Some(ReminderHook::Claude) = hook {
                output(
                    &serde_json::json!({"hookSpecificOutput": {
                        "hookEventName": "UserPromptSubmit", "additionalContext": note
                    }}),
                    true,
                )?;
            } else {
                print!("{note}");
            }
        }
        return Ok(());
    }
    let root = store_path(path)?;
    let id = match action {
        LogAction::Choice { id, what, pick, over, why, location } => {
            log::choice(&root, &id, location, log::Choice { what, pick, over, why })
                .context("cannot record choice; fix: pass nonempty text and --over 'name: reason'; see ade log choice --help")?
        }
        LogAction::Qa { id, question, mut answer, location } => {
            if answer == "-" {
                answer.clear();
                io::stdin().read_to_string(&mut answer)?;
            }
            log::qa(&root, &id, location, question, answer)
                .context("cannot record question; fix: pass a published artifact, nonempty question and answer; see ade log qa --help")?
        }
        LogAction::Hide { id } => log::hide(&root, &id)
            .context("cannot hide entry; fix: use an entry id from ade log list")?,
        LogAction::List { id, json } => {
            let history = log::list(&root, &id)
                .context("cannot list history; fix: use a published artifact id from ade list")?;
            if json {
                return output(&history, true);
            }
            for entry in history {
                let field = |key: &str| entry[key].as_str().unwrap_or_default();
                let kind = field("kind");
                let detail = match kind {
                    "choice" => format!("{} → {}", field("what"), field("pick")),
                    "qa" => field("q").to_owned(),
                    _ => field("via").to_owned(),
                };
                println!("{} · {kind} · v{} · {}", field("id"), entry["version"], detail.replace(['\r', '\n'], " "));
            }
            return Ok(());
        }
        LogAction::Remind { .. } => unreachable!(),
    };
    println!("{id}");
    Ok(())
}

#[derive(Subcommand)]
enum DeliveryAction {
    /// Reserve an unsent message and print its claim token.
    Claim {
        id: String,
        #[arg(long, value_enum)]
        route: Option<comments::DeliveryRoute>,
        /// JSON identity of the actual target: address, machine, created_ms.
        #[arg(long)]
        recipient: Option<String>,
        /// Take over only this exact expired claim, never a released or replaced one.
        #[arg(long)]
        expected_token: Option<String>,
    },
    /// Read a message's delivery and comment state without updating the store.
    Status {
        id: String,
        #[arg(long, required = true)]
        json: bool,
    },
    /// Renew an unsent claim before starting transport.
    Refresh {
        id: String,
        #[arg(long)]
        token: String,
    },
    /// Free an unsent claim after transport reports failure.
    Release {
        id: String,
        #[arg(long)]
        token: String,
    },
    /// Record acceptance by the transport and permanently prevent another claim.
    Sent(DeliveryClaim),
    /// Record confirmed receipt of a sent message.
    Delivered(DeliveryClaim),
}

#[derive(clap::Args)]
struct DeliveryClaim {
    id: String,
    /// Refuse to update a different claim if this one was taken over.
    #[arg(long)]
    token: Option<String>,
}

fn deliver(root: &Path, action: DeliveryAction) -> Result<()> {
    use comments::DeliveryUpdate;
    let (claim, update) = match action {
        DeliveryAction::Claim {
            id,
            route,
            recipient,
            expected_token,
        } => {
            let recipient = recipient
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .context("invalid --recipient")?;
            println!(
                "{}",
                comments::claim(root, &id, route, recipient, expected_token.as_deref())?
            );
            return Ok(());
        }
        DeliveryAction::Status { id, json: _ } => {
            println!(
                "{}",
                serde_json::to_string(&comments::delivery_status(root, &id)?)?
            );
            return Ok(());
        }
        DeliveryAction::Refresh { id, token } => {
            return comments::update_delivery(root, &id, Some(&token), DeliveryUpdate::Refresh);
        }
        DeliveryAction::Release { id, token } => {
            return comments::update_delivery(root, &id, Some(&token), DeliveryUpdate::Release);
        }
        DeliveryAction::Sent(claim) => (claim, DeliveryUpdate::Sent),
        DeliveryAction::Delivered(claim) => (claim, DeliveryUpdate::Delivered),
    };
    comments::update_delivery(root, &claim.id, claim.token.as_deref(), update)
}

fn comment(root: &Path, action: CommentAction) -> Result<()> {
    match action {
        CommentAction::Add {
            id,
            kind,
            block,
            version,
            row,
            quote,
            start,
            end,
            highlight,
            body,
            prompt,
            entry,
            switch,
        } => {
            let anchor = block.map(|block| Anchor {
                block,
                row,
                quote,
                range: start
                    .zip(end)
                    .map(|(start, end)| model::Range { start, end }),
            });
            let kind = if highlight {
                Kind::Highlight
            } else {
                kind.unwrap_or(if anchor.is_some() {
                    Kind::Pin
                } else {
                    Kind::Feedback
                })
            };
            println!(
                "{}",
                comments::add(
                    root,
                    &id,
                    Add {
                        kind,
                        anchor,
                        observed_version: version,
                        body,
                        prompt,
                        entry,
                        switch,
                    }
                )?
            );
        }
        CommentAction::Reply { id, body, resolve } => {
            println!(
                "{}",
                comments::update(root, id, Update::Reply { body, resolve })?
            )
        }
        CommentAction::Resolve { id } => {
            println!("{}", comments::update(root, id, Update::Resolve)?)
        }
        CommentAction::Reopen { id } => println!("{}", comments::update(root, id, Update::Reopen)?),
        CommentAction::Delete { id } => println!("{}", comments::update(root, id, Update::Delete)?),
        CommentAction::Show {
            id,
            for_agent: _,
            alternate_recipient,
        } => {
            print!("{}", comments::for_agent(root, &id, alternate_recipient)?);
        }
    }
    Ok(())
}

fn store_path(path: Option<PathBuf>) -> Result<PathBuf> {
    path.or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share/ade")))
        .context("HOME is not set; pass --store or set ADE_STORE")
}
fn diagnostics(path: &Path, ds: &[report::Diagnostic]) -> (usize, usize) {
    let mut errors = 0;
    for d in ds {
        eprintln!("{}:{d}", path.display());
        if d.level == report::Level::Error {
            errors += 1;
        }
    }
    (errors, ds.len() - errors)
}
fn output(value: &impl serde::Serialize, compact: bool) -> Result<()> {
    let mut stdout = io::stdout().lock();
    if compact {
        serde_json::to_writer(&mut stdout, value)?;
    } else {
        serde_json::to_writer_pretty(&mut stdout, value)?;
    }
    stdout.write_all(b"\n")?;
    Ok(())
}
fn parse_asset_flags(specs: &[String]) -> Result<std::collections::BTreeMap<String, PathBuf>> {
    let mut map = std::collections::BTreeMap::new();
    for spec in specs {
        let (id, path) = spec
            .split_once('=')
            .with_context(|| format!("invalid --asset `{spec}`; expected id=path"))?;
        anyhow::ensure!(
            !id.is_empty() && !path.is_empty(),
            "invalid --asset `{spec}`"
        );
        map.insert(id.to_owned(), PathBuf::from(path));
    }
    Ok(map)
}

fn write_transformed(
    file: &Path,
    output: Option<&Path>,
    in_place: bool,
    content: &str,
) -> Result<()> {
    if in_place {
        std::fs::write(file, content).with_context(|| format!("write {}", file.display()))?;
    } else if let Some(out) = output {
        std::fs::write(out, content).with_context(|| format!("write {}", out.display()))?;
    } else {
        print!("{content}");
    }
    Ok(())
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Action::Check { file, assets } => {
            let _scope = media::bind_named_assets(parse_asset_flags(&assets)?);
            let (errors, warnings) = diagnostics(&file, &write::check(&file)?);
            println!("{}: {errors} errors, {warnings} warnings", file.display());
            if errors > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        Action::Recalc {
            file,
            output,
            in_place,
        } => {
            let src = std::fs::read_to_string(&file)
                .with_context(|| format!("read {}", file.display()))?;
            let (updated, count) =
                report::recalculate_source(&src).map_err(|e| anyhow::anyhow!(e))?;
            write_transformed(&file, output.as_deref(), in_place, &updated)?;
            if in_place || output.is_some() {
                eprintln!("{}: updated {count} formula cell(s)", file.display());
            }
        }
        Action::Tidy {
            file,
            output,
            in_place,
        } => {
            let src = std::fs::read_to_string(&file)
                .with_context(|| format!("read {}", file.display()))?;
            let (cleaned, notes) = report::tidy(&src);
            for note in &notes {
                eprintln!(
                    "{}:{}: tidy: {}: {}",
                    file.display(),
                    note.line,
                    note.kind,
                    note.message
                );
            }
            write_transformed(&file, output.as_deref(), in_place, &cleaned)?;
        }
        Action::Fill {
            id,
            entries,
            submit,
            json,
        } => {
            let root = store_path(cli.store)?;
            let mut pairs = Vec::with_capacity(entries.len());
            for entry in entries {
                let (k, v) = entry.split_once('=').with_context(|| {
                    format!("invalid assignment `{entry}`; expected name=value")
                })?;
                pairs.push((k.to_owned(), v.to_owned()));
            }
            let state = store::form::fill(&root, &id, &pairs, submit)?;
            if json {
                output(&state, true)?;
            } else {
                println!(
                    "{id}: {} answer(s){}",
                    state.answers.len(),
                    if state.submitted_ms.is_some() {
                        " (submitted)"
                    } else {
                        ""
                    }
                );
            }
        }
        Action::Form { id, json } => {
            let root = store_path(cli.store)?;
            let state = store::form::read(&root, &id)?;
            if json {
                output(&state, true)?;
            } else if state.answers.is_empty() {
                println!("no answers");
            } else {
                for (k, v) in &state.answers {
                    println!("{k}: {}", v.display_value());
                }
            }
        }
        Action::Publish {
            file,
            model,
            id,
            new,
            assets,
        } => {
            let _scope = media::bind_named_assets(parse_asset_flags(&assets)?);
            let root = store_path(cli.store)?;
            let author = store::author();
            match store::publish(&root, &file, id.as_deref(), author, model, new)? {
                store::Publish::Written(row, ds) => {
                    diagnostics(&file, &ds);
                    if row.version == 1 {
                        eprintln!(
                            "hint: if you chose between options that would each have worked, record each (at most 3): {} log choice --help",
                            store::ade_invocation(&root)
                        );
                    }
                    println!("{}", row.id);
                }
                store::Publish::Unchanged(id, ds) => {
                    diagnostics(&file, &ds);
                    println!("{id}");
                    eprintln!("unchanged");
                }
                store::Publish::Rejected(ds) => {
                    diagnostics(&file, &ds);
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
        Action::Write { guide: true, .. } => print!("{}", write::GUIDE),
        Action::Write {
            material,
            to,
            writer,
            ..
        } => {
            let to = to.context("--to is required")?;
            let root = store_path(cli.store)?;
            let draft = write::write(&root, &material, &to, &writer)?;
            diagnostics(&to, &draft.found);
            println!(
                "{}\n\n{}",
                store::publish_line(&root, &to, &write::label(&writer)),
                draft.source.trim_end()
            );
            if write::errors(&draft.found) > 0 {
                eprintln!("fix: edit {} before you publish it", to.display());
                return Ok(ExitCode::FAILURE);
            }
        }
        Action::List {
            live,
            scope,
            filter,
            my_turn,
            after,
            limit,
            json,
        } => {
            let root = store_path(cli.store)?;
            let size = limit.unwrap_or(if after.is_some() { 48 } else { 24 });
            let list = store::list(
                &root,
                &live,
                scope.as_deref(),
                filter.as_deref(),
                my_turn,
                size,
                after.as_deref(),
            )?;
            if json {
                output(&list, true)?;
            } else {
                print!("{list}");
            }
        }
        Action::Decision(cmd) => cmd.run(&store_path(cli.store)?)?,
        Action::View { id, cache, json } => {
            let view = store::view(&store_path(cli.store)?, &id, cache.as_deref())?;
            output(&view, json)?;
        }
        Action::Open { id, asset } => {
            let path = store::asset_path(&store_path(cli.store)?, &id, &asset)?;
            let opener = if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            let status = Command::new(opener)
                .arg(path)
                .status()
                .with_context(|| format!("could not start {opener}"))?;
            anyhow::ensure!(status.success(), "{opener} exited with {status}");
        }
        Action::Comment(action) => comment(&store_path(cli.store)?, action)?,
        Action::Log(action) => history_log(cli.store, action)?,
        Action::Deliver(action) => deliver(&store_path(cli.store)?, action)?,
        Action::Seen { id, version } => store::seen(&store_path(cli.store)?, &id, version)?,
        Action::Confirm { id, version, undo } => {
            store::confirm(&store_path(cli.store)?, &id, version, undo)?
        }
        Action::Delete {
            id,
            version,
            yes: _,
        } => store::delete(&store_path(cli.store)?, &id, version)?,
        Action::Count { unseen: _ } => {
            println!("{}", store::count_unseen(&store_path(cli.store)?)?)
        }
        Action::Outline { id } => print!("{}", store::outline(&store_path(cli.store)?, &id)?),
        Action::Read { id, block, to } => {
            let root = store_path(cli.store)?;
            if let Some(path) = to {
                println!("{}", store::read_to(&root, &id, &path)?.display());
            } else {
                print!("{}", store::read(&root, &id, block.as_deref())?);
            }
        }
        Action::Comments { id, open } => print!(
            "{}",
            comments::list_for_agent(&store_path(cli.store)?, &id, open)?
        ),
        Action::Patch {
            id,
            block,
            version,
            reply_to,
            reply,
            file,
        } => {
            let root = store_path(cli.store)?;
            let reply = reply_to.zip(reply);
            let src = if file == Path::new("-") {
                let mut text = String::new();
                io::stdin().read_to_string(&mut text)?;
                text
            } else {
                std::fs::read_to_string(&file)
                    .with_context(|| format!("read {}", file.display()))?
            };
            match store::patch(&root, &id, &block, version, &src, reply.as_ref())? {
                store::Patch::Rejected(ds) => {
                    diagnostics(&file, &ds);
                    return Ok(ExitCode::FAILURE);
                }
                store::Patch::Published(row, ds) => {
                    diagnostics(&file, &ds);
                    println!("{}", row.id);
                    if let Some((thread, body)) = reply {
                        let fix = format!(
                            "v{} is published but the reply is not saved; fix: run {} comment reply",
                            row.version,
                            store::ade_invocation(&root)
                        );
                        let reply = Update::Reply {
                            body,
                            resolve: false,
                        };
                        println!("{}", comments::update(&root, thread, reply).context(fix)?);
                    }
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("ade: {err:#}");
            ExitCode::FAILURE
        }
    }
}
