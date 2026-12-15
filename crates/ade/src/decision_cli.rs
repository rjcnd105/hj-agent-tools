use crate::store::comments::decision::{self, Response};
use anyhow::Result;
use clap::{Args, Subcommand};
use std::path::Path;

#[derive(Args)]
pub struct Command {
    #[command(subcommand)]
    action: Action,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Action {
    List {
        /// active includes both open and answered cards, without closed history.
        #[arg(long, default_value = "open", value_parser = ["open", "answered", "active", "all"])]
        state: String,
        #[arg(long)]
        since_ms: Option<u64>,
    },
    Get {
        /// <artifact>:<block> or <artifact>:form
        key: String,
        /// Acknowledge delivery when this terminal is the author. Never resolve the Pin.
        #[arg(long)]
        ack: bool,
    },
    Answer {
        key: String,
        #[arg(long)]
        rev: String,
        #[arg(long)]
        choice: Option<String>,
        #[arg(long, allow_hyphen_values = true)]
        text: Option<String>,
        /// Replace exactly this answer's delivery ID.
        #[arg(long)]
        replace: Option<String>,
        /// Record an answer the user already gave in chat, without redelivery.
        #[arg(long, value_parser = ["agent"])]
        via: Option<String>,
    },
    Dismiss {
        key: String,
        #[arg(long)]
        rev: String,
    },
    DeliverForm {
        artifact: String,
    },
}

impl Command {
    pub fn run(self, root: &Path) -> Result<()> {
        let result = match self.action {
            Action::List { state, since_ms } => decision::list(root, &state, since_ms)?,
            Action::Get { key, ack } => serde_json::to_value(decision::get(root, &key, ack)?)?,
            Action::Answer {
                key,
                rev,
                choice,
                text,
                replace,
                via,
            } => decision::answer(
                root,
                &key,
                &rev,
                Response::Answer {
                    choice,
                    text,
                    replace,
                    via_agent: via.is_some(),
                },
            )?,
            Action::Dismiss { key, rev } => decision::answer(root, &key, &rev, Response::Dismiss)?,
            Action::DeliverForm { artifact } => decision::deliver_form(root, &artifact)?,
        };
        crate::output(&result, self.json)
    }
}
