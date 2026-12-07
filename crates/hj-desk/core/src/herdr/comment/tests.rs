use super::*;
use crate::forge::PrState;
use serde_json::json;

fn ticket() -> Ticket {
    serde_json::from_value(json!({
        "key": "ABC-1", "title": "Retry policy", "status": {"name": "Open", "category": "todo"},
        "url": "https://example.test/browse/ABC-1", "description": crate::ticket::TicketBody::from("Description sentinel")
    }))
    .unwrap()
}

fn comment(index: usize, body: String) -> Comment {
    Comment { id: index.to_string(), author: "Mina".into(), author_id: None, created: format!("2026-12-08T12:{:02}:00Z", index % 60), body: body.into() }
}

#[test]
fn ticket_prefix_is_chronological_and_later_comments_do_not_affect_its_content() {
    let ticket = ticket();
    let mut comments: Vec<_> = (0..4).map(|i| comment(i, format!("body-{i}-unique"))).collect();
    let text = ticket_comment_context_packet(&ticket, &comments, 2, "   ");
    assert!(text.contains("Ticket: ABC-1 · Retry policy\nStatus: Open\nURL: https://example.test/browse/ABC-1"));
    assert!(text.contains("Description sentinel\n\nComments (1..=3 of 4):"));
    assert!(text.find("body-0-unique") < text.find("body-1-unique"));
    assert!(text.find("body-1-unique") < text.find("[Target comment] Comment #3"));
    assert!(text.contains("[Target comment] Comment #3 · Mina · 2026-12-08T12:02:00Z\nbody-2-unique"));
    assert!(text.ends_with(DEFAULT_REQUEST));
    assert!(!text.contains("body-3-unique"));
    comments[3] = comment(3, "different later content".repeat(20_000));
    assert_eq!(text, ticket_comment_context_packet(&ticket, &comments, 2, ""));
    let invalid = ticket_comment_context(&ticket, &comments, usize::MAX, "");
    assert!(invalid.included.is_none() && !invalid.packet.contains("body-0-unique"));
}

#[test]
fn huge_threads_keep_the_complete_target_and_request_when_they_fit() {
    let ticket = ticket();
    let request = "Check the error path.";
    let target = format!("Full target {}", "검증".repeat(380));
    let mut comments: Vec<_> = (0..100).map(|i| comment(i, format!("older-{i}-{}", "가".repeat(170)))).collect();
    comments[98] = comment(98, target.clone());
    comments[99] = comment(99, "never include this last comment".into());
    let context = ticket_comment_context(&ticket, &comments, 98, request);
    let range = context.included.unwrap();
    assert_eq!(*range.end(), 99);
    assert!(*range.start() > 1 && *range.start() < 99);
    assert!(context.packet.len() <= MAX_BYTES);
    assert!(!context.clipped);
    assert!(context.packet.contains(&target));
    assert!(context.packet.ends_with(request));
    assert!(context.packet.contains("Description sentinel") && context.packet.contains("Earlier comments omitted"));
    assert!(!context.packet.contains("never include this"));
    for (i, _) in comments.iter().enumerate().take(98) {
        assert_eq!(context.packet.contains(&format!("older-{i}-")), range.contains(&(i + 1)), "comment {}", i + 1);
    }
}

#[test]
fn oversized_multibyte_fields_and_terminal_controls_are_bounded() {
    let mut ticket = ticket();
    ticket.key = TicketKey::parse(&format!("A-{}", "1".repeat(MAX_BYTES))).unwrap();
    ticket.title = "제목".repeat(MAX_BYTES);
    let body = format!("safe-start\x1b[201~\x00{}", "한".repeat(MAX_BYTES));
    let comments = [comment(0, body)];
    let request = format!("Request-start {}", "🦀".repeat(MAX_BYTES));
    let context = ticket_comment_context(&ticket, &comments, 0, &request);
    assert!(context.packet.len() <= MAX_BYTES && context.clipped);
    assert!(context.packet.contains("safe-start") && context.packet.contains("Request-start"));
    assert!(!context.packet.contains(['\0', '\x1b']));
}

#[test]
fn prepared_first_comment_reads_only_a_bounded_prefix_and_never_revisits_the_thread() {
    use crate::ticket::FULL_TEXT_PROJECTIONS;
    use std::cell::Cell;

    let full_projections = FULL_TEXT_PROJECTIONS.get();
    let mut ticket = ticket();
    let body = "한🦀".repeat(300_000);
    ticket.description = body.clone().into();
    let target = comment(0, format!("first comment {body}"));
    let reads = Cell::new(0);
    let prepared = prepare_ticket_comment_context(&ticket, 1_001, 0, |index| {
        assert_eq!(index, 0, "no access to the 1,000 comments after the target");
        reads.set(reads.get() + 1);
        (&target).into()
    });
    let prepared_body = &prepared.target.as_ref().unwrap().body;
    assert!(prepared_body.truncated);
    assert!(prepared_body.bytes_read <= prepared_body.limit + 4);
    assert!(ticket_body(&ticket.description, 1_024).bytes_read <= 1_028);
    for request in ["", "explain", "explain inline", &"🦀".repeat(MAX_BYTES)] {
        let context = prepared.with_request(request);
        assert!(context.packet.len() <= MAX_BYTES && context.clipped);
        assert_eq!(context.included, Some(1..=1));
        assert!(context.packet.contains("first comment"));
    }
    assert_eq!(reads.get(), 1, "request edits never revisit the source");
    assert_eq!(FULL_TEXT_PROJECTIONS.get(), full_projections, "the Ticket description and body must never be flattened in full");
}

#[test]
fn oversized_earlier_comment_is_the_last_body_looked_up() {
    let reads = std::cell::RefCell::new(Vec::new());
    let ticket = ticket();
    let large = comment(9, "not included 🦀".repeat(MAX_BYTES));
    let target = comment(10, "selected".into());
    let prepared = prepare_ticket_comment_context(&ticket, 2_000, 10, |index| {
        reads.borrow_mut().push(index);
        match index {
            10 => (&target).into(),
            9 => (&large).into(),
            _ => panic!("read past the first omitted comment"),
        }
    });
    let context = prepared.with_request("Review this");
    assert_eq!(context.included, Some(11..=11));
    assert!(context.packet.contains(OMITTED) && !context.packet.contains("not included"));
    assert_eq!(*reads.borrow(), [10, 9]);
}

#[test]
fn pr_packet_preserves_metadata_location_and_exact_cutoff() {
    let pr: PullRequest = serde_json::from_value(json!({
        "id": 12, "title": "Retry policy", "source": "ABC-1-retry", "target": "main", "state": "open",
        "url": "https://example.test/pull/12", "description": "Retry description"
    }))
    .unwrap();
    assert_eq!(pr.state, PrState::Open);
    let comments: Vec<_> = (0..4)
        .map(|i| PrComment {
            id: format!("comment-{i}"),
            author: "Mina".into(),
            created: "2026-12-08T12:00:00Z".into(),
            body: format!("review-{i}-body"),
            location: (i == 2).then(|| "retry-policy-backoff.ts:48".into()),
            inline: i == 2,
        })
        .collect();
    let packet = pr_comment_context_packet("shop", &pr, &TicketKey::find_all(&pr.source), &comments, 2, "Try exponential backoff.");
    assert!(packet.contains("Repository: shop\nPR #12 · Retry policy\nBranches: ABC-1-retry -> main\nState: Open"));
    assert!(packet.contains("Linked Tickets: ABC-1\n\nDescription excerpt:\nRetry description"));
    assert!(packet.find("review-0-body") < packet.find("review-1-body"));
    assert!(packet.contains("[Target comment] Comment #3 · Mina · 2026-12-08T12:00:00Z\nLocation: retry-policy-backoff.ts:48\nreview-2-body"));
    assert!(!packet.contains("review-3-body"));
    assert!(packet.contains(PR_COMMENT_WINDOW_NOTE));
    assert!(packet.ends_with("Request: Try exponential backoff."));

    let exact = pr_comment_only_context("shop", &pr, &[], &comments[2], "");
    assert!(exact.included.is_none(), "the older comment has no known ordinal");
    assert!(exact.packet.contains(PR_COMMENT_ONLY_NOTE));
    assert!(exact.packet.contains("[Target comment] Comment · Mina"));
    assert!(exact.packet.contains("Location: retry-policy-backoff.ts:48\nreview-2-body"));
    assert!(!exact.packet.contains("review-0-body") && !exact.packet.contains("review-3-body"));
}
