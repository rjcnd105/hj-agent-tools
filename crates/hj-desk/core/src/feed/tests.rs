use super::*;
use crate::fixture;

fn ticket_comment(source: &TrackerSource, at: i64) -> FeedItem {
    FeedItem::ticket_comment(
        source,
        TicketCommentEntry {
            key: TicketKey::parse("IN-1").unwrap(),
            ticket_title: "Title".into(),
            ticket_url: "https://example.test/browse/IN-1?secret=value".into(),
            comment: Comment { id: "comment-1".into(), author: "Mina".into(), author_id: None, created: String::new(), body: "A comment".into() },
            at,
        },
    )
}

fn activity(desk: &str, at: i64, kind: PrActivityKind) -> FeedItem {
    FeedItem::pr_activity(
        desk,
        "shared-repo",
        PrActivity {
            id: "activity-1".into(),
            pr_id: 1,
            pr_title: "Title".into(),
            source_branch: "feature".into(),
            url: "https://example.test/pull/1?secret=value".into(),
            author: "Mina".into(),
            at,
            kind,
            excerpt: String::new(),
            location: None,
        },
    )
}

#[test]
fn orders_by_time_signal_desk_and_id_after_deduplication() {
    let at = 1_800_000_000;
    let build = activity("Shop", at, PrActivityKind::Build { state: BuildState::Failed });
    let review = activity("Pay", at, PrActivityKind::Review { state: ReviewState::ChangesRequested });
    let comment = |desk: &str| activity(desk, at, PrActivityKind::Comment { comment_id: "inline-1".into(), inline: true });
    let shared = FeedItem { excerpt: "Detailed".into(), location: Some("path.rs:5".into()), ..comment("Shop") };
    let newer = ticket_comment(&TrackerSource::new("Shop", "tracker"), at + 1);
    let mut a = ticket_comment(&TrackerSource::new("Pay", "tracker"), at);
    a.id = "a".into();
    let b = FeedItem { id: "b".into(), ..a.clone() };
    let input = [review.clone(), b.clone(), comment("Pay"), newer.clone(), a.clone(), shared.clone(), build.clone()];
    let expected = [newer, build, review, a, b, shared];
    assert_eq!(merge_and_sort(input.clone(), at, 60), expected);
    assert_eq!(merge_and_sort(input.into_iter().rev(), at, 60), expected);
    assert!(expected.iter().all(|item| !item.url.contains('?')));
}

#[test]
fn keeps_retention_boundary_and_both_caps() {
    let now = 1_800_000_000;
    let cutoff = since(now);
    let source = TrackerSource::new("Shop", "jira");
    let every = (0..=FEED_ALL_DESKS_CAP as i64 + 1).map(|i| FeedItem { id: format!("{i:03}"), ..ticket_comment(&source, cutoff - 1 + i) });
    let uncapped = merge_and_sort(every.clone(), now, usize::MAX);
    assert_eq!(uncapped.len(), FEED_ALL_DESKS_CAP + 1);
    assert_eq!(uncapped.last().unwrap().at, cutoff);
    assert_eq!(merge_and_sort(every.clone(), now, FEED_PER_DESK_CAP), uncapped[..FEED_PER_DESK_CAP]);
    assert_eq!(merge_and_sort(every, now, FEED_ALL_DESKS_CAP), uncapped[..FEED_ALL_DESKS_CAP]);
}

#[test]
fn caps_each_category_independently_without_reordering() {
    let source = TrackerSource::new("Shop", "jira");
    let at = 1_800_000_000;
    let pr = activity("Shop", at, PrActivityKind::State { state: PrState::Open });
    let ticket = ticket_comment(&source, at - 1);
    let slack = FeedItem { target: FeedTarget::Slack { channel_id: "DM".into() }, kind: FeedKind::SlackDm, at: at - 2, ..ticket.clone() };
    let mut cap = CategoryCap::default();
    let items = [&pr, &ticket, &slack].into_iter().flat_map(|item| std::iter::repeat_n(item, 48)).filter(|item| cap.admit(&item.target));
    let expected = [&pr, &ticket, &slack].into_iter().flat_map(|item| std::iter::repeat_n(item, 40));
    assert!(items.eq(expected));
}

#[test]
fn eventual_concrete_activity_replaces_only_nearby_fallbacks_for_the_same_target() {
    let at = 1_800_000_000;
    let source = TrackerSource::new("Shop", "jira");
    let other = TrackerSource::new("Pay", "jira");
    let ticket = fixture::ticket("IN-1", "Title", "진행 중", None);
    let pr: PullRequest = serde_json::from_value(serde_json::json!({
        "id":1,"title":"Title","source":"feature","target":"main","state":"open","url":"https://example.test/pr/1",
        "author":"Lee","approvals":0,"comments":0,"updated_at": at
    }))
    .unwrap();
    let cached_ticket = ticket_update(&source, &ticket, at, since(at), &[]).unwrap();
    let unrelated_ticket = ticket_update(&other, &ticket, at, since(at), &[]).unwrap();
    let cached_pr = pr_updates("Shop", "shared-repo", &pr, since(at), &[]).pop().unwrap();
    let merged = PullRequest { state: PrState::Merged, merged_at: Some(at + 10), ..pr.clone() };
    assert!(matches!(
        pr_updates("Shop", "shared-repo", &merged, since(at), std::slice::from_ref(&cached_pr))[0].kind,
        FeedKind::PrState { state: PrState::Merged }
    ));
    let comment = ticket_comment(&source, at + 60);
    let review = activity("Shop", at - 60, PrActivityKind::Review { state: ReviewState::Approved });
    assert_eq!(ticket_update(&source, &ticket, at, since(at), std::slice::from_ref(&comment)), None);
    assert!(pr_updates("Shop", "shared-repo", &pr, since(at), std::slice::from_ref(&review)).is_empty());
    let transition = ticket_transition(&source, &ticket, at, since(at)).unwrap();
    let transition: FeedItem = serde_json::from_value(serde_json::to_value(transition).unwrap()).unwrap();
    let actual = merge_and_sort([cached_ticket.clone(), unrelated_ticket.clone(), cached_pr.clone(), comment, review, transition.clone()], at, 60);
    assert_eq!(actual.len(), 4);
    assert!(actual.contains(&transition));
    assert!(actual.contains(&unrelated_ticket));
    assert!(!actual.contains(&cached_ticket));
    assert!(!actual.contains(&cached_pr));
    let later = ticket_comment(&source, at + 61);
    assert_eq!(merge_and_sort([cached_ticket.clone(), later], at, 60).last(), Some(&cached_ticket));
}

#[test]
fn excerpt_removes_markup_and_url_queries_before_capping_at_a_utf8_boundary() {
    let input = "> # Heading\n```rust\n  x() \n```\n[example](https://example.test/path?signature=private) ![capture](https://example.test/x?a=b)\n  HTTPS://example.test/view?token=private\u{2003}last";
    assert_eq!(excerpt(input), "Heading x() example [Image: capture] HTTPS://example.test/view last");
    for prefix in ["", "a", "ab", "abc"] {
        let input = format!("{prefix}{}", "🦊".repeat(100));
        let actual = excerpt(&input);
        assert!(actual.len() <= FEED_EXCERPT_MAX_BYTES && actual.len() > FEED_EXCERPT_MAX_BYTES - 4);
        assert!(actual.ends_with('…'));
        assert!(input.starts_with(actual.strip_suffix('…').unwrap()));
    }
}
