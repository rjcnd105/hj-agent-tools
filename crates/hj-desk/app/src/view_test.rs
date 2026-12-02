//! Read-only query preview shared by the add dialog and `hj-desk view test`.

use anyhow::Result;
use hj_desk_core::{
    cli,
    config::Config,
    run::System,
    ticket::{Ticket, TicketKey},
};
use std::path::Path;

#[derive(Clone)]
pub(crate) struct Preview {
    pub count: usize,
    pub rows: Vec<(TicketKey, String)>,
}

impl Preview {
    pub fn from_search(tickets: Vec<Ticket>) -> Self {
        Self { count: tickets.len(), rows: tickets.into_iter().take(5).map(|ticket| (ticket.key, ticket.title)).collect() }
    }

    pub fn count_label(&self) -> String {
        format!("{} tickets", self.count)
    }

    fn text(&self) -> String {
        std::iter::once(self.count_label())
            .chain(self.rows.iter().map(|(key, title)| format!("{key}\t{}", title.replace(['\t', '\r', '\n'], " "))))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn run(args: &[String], path: &Path, demo: bool) -> Result<String> {
    let config = Config::load(path)?;
    let cli::ViewTest { desk, tracker, query } = cli::view_test(&config, args)?;
    let tracker = config.desk(&desk).and_then(|desk| desk.tracker(&tracker)).expect("validated test target");
    let provider = if demo { crate::demo::preview_provider(tracker) } else { hj_desk_providers::ticket_provider(tracker, &System)? };
    Ok(Preview::from_search(provider.search(&query)?).text())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hj_desk_core::{
        config::{Desk, DeskTracker, Tracker},
        fixture,
        ticket::TicketProvider,
    };

    #[test]
    fn view_test_prints_a_count_and_five_tickets_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let tracker = Tracker::jira("example.atlassian.net", "me@example.test");
        let config = Config {
            desks: vec![Desk { name: "Lab".into(), trackers: vec![DeskTracker::new("jira", tracker.clone())], ..Default::default() }],
            ..Default::default()
        };
        config.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let query = fixture::demo_keys::SHOP_PROJECT;
        let expected = crate::demo::preview_provider(&tracker).search(query).unwrap();
        assert!(expected.len() >= 5);
        let output = run(&["--query".into(), query.into()], &path, true).unwrap();
        assert_eq!(output.lines().next(), Some(format!("{} tickets", expected.len()).as_str()));
        assert_eq!(output.lines().count(), 6);
        assert_eq!(std::fs::read(path).unwrap(), bytes);

        let board = fixture::Tickets::new((1..=6).map(|n| fixture::ticket(&format!("ABC-{n}"), "Test query", "할 일", None)).collect());
        let key = TicketKey::parse("ABC-1").unwrap();
        board.add_comment(&key, "Keep this comment").unwrap();
        let before = board.search("ABC").unwrap();
        let comments = board.comments(&key).unwrap();
        let statuses = board.statuses("ABC").unwrap();
        let preview = Preview::from_search(board.search("ABC").unwrap());
        assert_eq!(preview.count, 6);
        assert_eq!(preview.rows.len(), 5);
        assert_eq!(board.search("ABC").unwrap(), before);
        assert_eq!(board.comments(&key).unwrap(), comments);
        assert_eq!(board.statuses("ABC").unwrap(), statuses);
    }
}
