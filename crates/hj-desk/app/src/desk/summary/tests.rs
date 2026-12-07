use super::{FeedItem, FeedOrigin, FeedRefresh, FeedTarget, HjDesk, Kind, Scope, Selection, SelectionKind, Snapshot};
use crate::{
    demo::{self, PAY, SHOP},
    desk::cache_tests::open_with,
    model::{self, Prs, feed::FeedRequest},
    tests::{open_demo, wait_for_first_snapshot},
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Pixels, TestAppContext, Window, component::WindowExt as _, px, size, test::TestWindowExt as _,
};
use hj_desk_core::{
    config::Config,
    feed::{self, FeedKind, PrActivity, RecentTicketScope, TicketCommentEntry},
    fixture::{self, DOCUMENT_KEY},
    forge::{Forge, MergeStrategy, NewPullRequest, PullRequest, ReadOnlyForge},
    run::{Cmd, Output, Runner},
    ticket::{Comment, Status, Ticket, TicketKey, TicketProvider, TrackerSource, Transition},
};
use hj_desk_providers::{github::Github, time};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

fn frame<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &'static str) {
    frame(cx, handle, |window, cx| window.click(id, cx));
    cx.run_until_parked();
}

fn panes(window: &Window) -> [Bounds<Pixels>; 3] {
    ["desk-left-column", "graph-pane", "detail-pane"].map(|id| window.find(id).bounds())
}

fn assert_docked(window: &Window, width: f32, centre_min: f32) -> Bounds<Pixels> {
    assert_eq!(window.viewport_size().width, px(width));
    let [left, centre, detail] = panes(window);
    let summary = window.find("summary-pane").bounds();
    let [left_w, centre_w, detail_w, summary_w] = [left, centre, detail, summary].map(|pane| pane.size.width);
    assert!(
        left_w >= px(320.) && centre_w >= px(centre_min) && detail_w >= px(352.) && summary_w >= px(256.),
        "at {width}px: Left {left_w:?} (min 320px), Centre {centre_w:?} (min {centre_min}px), Detail {detail_w:?} (min 352px), Summary {summary_w:?} (min 256px)"
    );
    assert!(left.right() <= centre.left() && centre.right() <= detail.left() && detail.right() <= summary.left());
    assert_eq!(window.find("summary-header").bounds().left(), summary.left(), "the docked Summary leaves its left edge to the splitter");
    assert_eq!(summary.right(), window.find("desk-panes").bounds().right());
    centre
}

#[gpui_kit::test]
fn summary_slack_filter_shows_demo_mention_and_dm_and_applies_rules(cx: &mut TestAppContext) {
    let (config, mut backend) = demo::build().unwrap();
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.slack.get_mut(SHOP).unwrap().token = demo::SLACK_SUMMARY_TOKEN.into();
        backend
    });
    let (handle, desk) = open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "summary-kind-slack");
    let dm_url = frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-kind-slack").label(), Some("Slack"));
        assert_eq!(window.find("summary-kind-slack").checked(), Some(true));
        let mention = window.find("summary-item-0");
        let mention = mention.label().unwrap();
        for piece in ["#release-coordination-and-checkout-updates", "Release coordinator", "Mention", "staging checklist"] {
            assert!(mention.contains(piece), "{mention}");
        }
        let dm = window.find("summary-item-1");
        let dm = dm.label().unwrap();
        for piece in ["DM with Release coordinator", "Direct message", "staging smoke test"] {
            assert!(dm.contains(piece), "{dm}");
        }
        assert!(window.try_find("summary-item-2").is_none());
        assert!(desk.read(cx).summary_url(0).unwrap().starts_with("https://example.slack.com/archives/CDEMOFEED/p"));
        let dm_url = desk.read(cx).summary_url(1).unwrap();
        assert!(dm_url.starts_with("https://example.slack.com/archives/DDEMOFEED/p"));
        dm_url.to_owned()
    });
    click(cx, handle, "summary-item-1");
    assert_eq!(cx.opened_url().as_deref(), Some(dm_url.as_str()));
    click(cx, handle, "summary-rules");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-rule-slack-mentions").checked(), Some(true));
        assert_eq!(window.find("summary-rule-slack-dms").checked(), Some(true));
        window.click("summary-rule-slack-mentions", cx);
    });
    click(cx, handle, "summary-rules-save");
    frame(cx, handle, |window, _| {
        assert!(window.find("summary-item-0").label().unwrap().contains("Direct message"));
        assert!(window.try_find("summary-item-1").is_none());
    });
}

#[gpui_kit::test]
fn summary_refresh_bypasses_fingerprint_in_this_desk_without_git_or_herdr(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "summary-scope");
    let text = "Fresh only after clicking Summary refresh";
    let (runner, before) = cx.read(|cx| {
        let desk = desk.read(cx);
        let session = desk.session.as_ref().unwrap();
        let active = desk.desk().unwrap();
        let tracker = session.backend.trackers.in_tracker(&active.name, &active.trackers[0].id).unwrap();
        // This changes the in-memory demo provider, not the settled View or the live services.
        tracker.add_comment(&TicketKey::parse(DOCUMENT_KEY).unwrap(), text).unwrap();
        let runner = session.backend.demo_runner.as_ref().unwrap().clone();
        let before = runner.commands().len();
        (runner, before)
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-scope").label(), Some("This Desk"));
        assert_ne!(window.find("summary-refresh").disabled(), Some(true));
        assert!(!desk.read(cx).summary.feed.items.iter().any(|item| item.excerpt == text));
        window.click("summary-refresh", cx);
        window.render_frame(cx);
        let refreshing = window.find("summary-refresh");
        assert_eq!(refreshing.label(), Some("Refreshing Summary"));
        assert_eq!(refreshing.disabled(), Some(true));
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("summary-refresh").label(), Some("Refresh Summary"));
        assert_ne!(window.find("summary-refresh").disabled(), Some(true));
        let item = window.find("summary-item-0");
        assert!(item.label().unwrap().contains(text), "new comment is visible: {item:?}");
    });
    cx.read(|cx| {
        let desk = desk.read(cx);
        let new = desk.summary.feed.items.iter().filter(|item| item.excerpt == text).collect::<Vec<_>>();
        assert_eq!(new.len(), 1, "only the active Desk gets the refreshed comment");
        assert_eq!(new[0].desk, desk.desk().unwrap().name);
    });
    assert!(runner.commands()[before..].iter().all(|command| !matches!(command.program.as_str(), "git" | "hc" | "hc-team")));
}

#[gpui_kit::test]
fn summary_rules_save_and_refresh_watched_status_without_disabled_events(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let (path, runner) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone())
    });
    let watched = fixture::demo_keys::WATCHED_TICKET;
    let is_watched = |item: &FeedItem| matches!(&item.target, FeedTarget::Ticket { key, .. } if key.as_str() == watched);
    cx.read(|cx| {
        let feed = &desk.read(cx).summary.feed.items;
        assert!(feed.iter().any(is_watched));
        assert!(feed.iter().any(|item| matches!(item.kind, FeedKind::TicketComment)));
        assert!(feed.iter().any(|item| matches!(item.kind, FeedKind::PrBuild { .. })));
    });
    click(cx, handle, "summary-rules");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-rule-watched").checked(), Some(true));
        window.click("summary-rule-watched", cx);
    });
    click(cx, handle, "summary-rules-save");
    assert!(!Config::load(&path).unwrap().summary.include_watched_tickets);
    cx.read(|cx| assert!(!desk.read(cx).summary.feed.items.iter().any(is_watched)));
    click(cx, handle, "summary-rules");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-rule-watched").checked(), Some(false));
        assert_eq!(window.find("summary-rule-days-14").checked(), Some(true));
        for control in ["summary-rule-assigned", "summary-rule-watched", "summary-rule-ticket-comments", "summary-rule-pr-builds", "summary-rule-days-7"] {
            window.click(control, cx);
        }
        window.click("summary-rule-extra-jql", cx);
        window.input("project = ABC", cx);
    });
    let before = runner.commands().len();
    click(cx, handle, "summary-rules-save");
    frame(cx, handle, |window, _| assert!(window.try_find("summary-rules-dialog").is_none()));
    let rules = Config::load(&path).unwrap().summary;
    assert_eq!(rules.days(), 7);
    assert_eq!(rules.extra_jql(), Some("project = ABC"));
    assert!(rules.include_watched_tickets && rules.ticket_status_changes);
    assert!(!rules.include_assigned_tickets && !rules.ticket_comments && !rules.pr_build_failures);
    assert!(runner.commands()[before..].iter().all(|command| !matches!(command.program.as_str(), "git" | "hc" | "hc-team")));
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert_eq!(desk.session.as_ref().unwrap().config.summary, rules);
        let feed = &desk.summary.feed.items;
        assert!(feed.iter().any(
            |item| matches!(&item.target, FeedTarget::Ticket { key, .. } if key.as_str() == watched) && matches!(item.kind, FeedKind::TicketStatus { .. })
        ));
        assert!(feed.iter().all(|item| !matches!(item.kind, FeedKind::TicketComment | FeedKind::PrBuild { .. })));
    });
    let status_before =
        cx.read(|cx| desk.read(cx).summary.feed.items.iter().filter(|item| matches!(item.kind, FeedKind::TicketStatus { .. })).cloned().collect::<Vec<_>>());
    click(cx, handle, "summary-rules");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-rule-watched").checked(), Some(true));
        assert_eq!(window.find("summary-rule-extra-jql").value(), Some("project = ABC"));
        window.click("summary-rule-ticket-status", cx);
    });
    click(cx, handle, "summary-rules-save");
    cx.read(|cx| assert!(!desk.read(cx).summary.feed.items.iter().any(|item| matches!(item.kind, FeedKind::TicketStatus { .. }))));
    assert!(!Config::load(&path).unwrap().summary.ticket_status_changes);
    click(cx, handle, "summary-rules");
    click(cx, handle, "summary-rule-ticket-status");
    click(cx, handle, "summary-rules-save");
    cx.read(|cx| {
        let feed = &desk.read(cx).summary.feed.items;
        assert!(status_before.iter().all(|item| feed.contains(item)), "re-enabling restores the original cards, with their original times and IDs");
        assert_eq!(feed.iter().filter(|item| matches!(item.kind, FeedKind::TicketStatus { .. })).count(), status_before.len());
    });
}

#[gpui_kit::test]
fn default_width_docks_summary_without_hiding_the_graph_author(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "tickets-row-ABC-135");
    let docked = frame(cx, handle, |window, _| {
        let centre = assert_docked(window, 1440., 416.);
        let cells = window.find_all("graph-author-cell");
        assert!(
            cells.iter().any(|cell| cell.label() == Some("Riley") && cell.visible() && cell.bounds().right() <= centre.right()),
            "Graph {centre:?}, author cells {:?}",
            cells.iter().map(|cell| (cell.label(), cell.visible(), cell.bounds())).collect::<Vec<_>>()
        );
        centre
    });

    click(cx, handle, "titlebar-summary");
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("summary-pane").is_none());
        assert!(panes(window)[1].size.width > docked.size.width);
        window.press("cmd-\\", cx);
    });
    frame(cx, handle, |window, _| {
        assert_docked(window, 1440., 416.);
    });
}

#[gpui_kit::test]
fn wide_window_opens_all_four_columns_by_default(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    cx.simulate_window_resize(handle, size(px(1920.), px(1080.)));
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "tickets-row-ABC-135");
    frame(cx, handle, |window, _| {
        assert_docked(window, 1920., 800.);
    });
}

#[gpui_kit::test]
fn detail_visibility_hands_its_width_to_graph_and_restores_the_split(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    cx.simulate_window_resize(handle, size(px(1600.), px(900.)));
    wait_for_first_snapshot(cx, &desk);
    for docked in [true, false] {
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("detail-pane").is_none());
            assert_eq!(window.try_find("summary-pane").is_some(), docked);
            window.click("tickets-row-ABC-135", cx);
        });
        let (left, graph, detail, summary) = frame(cx, handle, |window, cx| {
            let old = window.find("detail-pane").bounds();
            let from = gpui_kit::point(old.left(), old.center().y);
            window.drag(from, gpui_kit::point(from.x - px(20.), from.y), cx);
            let [left, graph, detail] = panes(window);
            assert!(detail.size.width > old.size.width, "the Detail width actually changed before closing");
            let header = window.find("detail-header").bounds();
            let close = window.find("detail-close").bounds();
            assert_eq!(header.size.height, px(32.));
            assert_eq!(close.size, size(px(24.), px(24.)));
            assert_eq!(header.right() - close.right(), px(12.));
            (left, graph, detail, window.try_find("summary-pane").map(|pane| pane.bounds()))
        });
        click(cx, handle, "detail-close");
        frame(cx, handle, |window, _| {
            assert!(window.try_find("detail-pane").is_none());
            assert_eq!(window.find("desk-left-column").bounds(), left);
            let expanded = window.find("graph-pane").bounds();
            assert_eq!(expanded.left(), graph.left());
            assert_eq!(expanded.right(), detail.right());
            assert_eq!(window.try_find("summary-pane").map(|pane| pane.bounds()), summary);
            let scale = window.scale_factor();
            let seam = expanded.right().scale(scale);
            let lines = window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    (quad.bounds.left() - seam).as_f32().abs() <= 2. * scale
                        && quad.bounds.size.width <= px(2.).scale(scale)
                        && quad.bounds.size.height >= expanded.size.height.scale(scale) - px(1.).scale(scale)
                })
                .collect::<Vec<_>>();
            assert_eq!(lines.len(), usize::from(docked), "no extra line at the Graph edge: {lines:?}");
            if let Some(summary) = summary {
                assert_eq!(expanded.right(), summary.left());
                assert_eq!(lines[0].bounds.size.width, px(1.).scale(scale));
            } else {
                assert_eq!(expanded.right(), window.find("desk-panes").bounds().right());
            }
        });
        click(cx, handle, "tickets-row-ABC-135");
        frame(cx, handle, |window, _| assert_eq!(panes(window), [left, graph, detail]));
        click(cx, handle, "detail-close");
        if docked {
            click(cx, handle, "summary-close");
        }
    }
}

fn assert_overlay(window: &Window, behind: [Bounds<Pixels>; 3]) {
    let overlay = window.find("summary-pane").bounds();
    let region = window.find("desk-panes").bounds();
    assert_eq!(panes(window), behind, "overlay must not reflow the underlying panes");
    assert_eq!(overlay.size.width, px(320.));
    assert_eq!(overlay.right(), region.right());
    assert_eq!(overlay.top(), region.top());
    assert_eq!(overlay.bottom(), region.bottom());
    assert_eq!(window.find("summary-header").bounds().left(), overlay.left() + px(1.), "the floating Summary draws its own left border");
    assert!(overlay.left() < behind[2].right());
}

#[gpui_kit::test]
fn narrow_summary_overlays_the_panes_and_closes_on_escape_or_card_click(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    cx.simulate_window_resize(handle, size(px(1280.), px(800.)));
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "titlebar-summary");
    frame(cx, handle, |window, cx| {
        assert!(window.find("summary-pane").visible());
        window.press("escape", cx);
        assert!(window.try_find("detail-pane").is_none());
        assert!(window.try_find("summary-pane").is_none());
        assert!(desk.read(cx).graph.focus.is_focused(window), "do not restore focus to a hidden Detail");
    });
    click(cx, handle, "tickets-row-ABC-135");
    let behind = frame(cx, handle, |window, cx| {
        assert_eq!(window.viewport_size(), size(px(1280.), px(800.)));
        assert!(window.try_find("summary-pane").is_none());
        let behind = panes(window);
        window.press("cmd-5", cx);
        behind
    });
    frame(cx, handle, |window, cx| {
        assert_overlay(window, behind);
        window.press("escape", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("summary-pane").is_none());
        assert_eq!(panes(window), behind);
        window.click("titlebar-summary", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_overlay(window, behind);
        assert_card(window, 0, "#12");
        window.click("summary-item-0", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| assert_pr_detail(window));
    // Single click jumps immediately; only dismissal waits for a possible double click.
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(window.try_find("summary-pane").is_none());
        assert_pr_detail(window);
    });
}

fn rows(desk: &HjDesk) -> impl Iterator<Item = &FeedItem> {
    desk.summary.rows.iter().map(|&ix| &desk.summary.feed.items[ix])
}

fn assert_card(window: &Window, ix: usize, target: &str) {
    let card = window.find(format!("summary-item-{ix}"));
    assert!(card.visible());
    assert_eq!(card.label().and_then(|label| label.split_once(", ")).map(|(key, _)| key), Some(target));
}

fn target_label(item: &FeedItem) -> String {
    match &item.target {
        FeedTarget::Ticket { key, .. } => key.as_str().to_owned(),
        FeedTarget::PullRequest { pr_id, .. } => format!("#{pr_id}"),
        FeedTarget::Slack { .. } => item.title.clone(),
    }
}

fn assert_rows(window: &Window, desk: &HjDesk, scope: &str, expected: &[&FeedItem]) {
    assert_eq!(window.find("summary-scope").label(), Some(scope));
    assert_eq!(rows(desk).collect::<Vec<_>>(), expected);
    // The list is virtualized: check the on-screen leading cards, not every model row.
    for (ix, item) in expected.iter().take(2).enumerate() {
        assert_card(window, ix, &target_label(item));
    }
}

#[gpui_kit::test]
fn scope_and_kind_filters_compose_and_ignore_the_desk_filter(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let all = cx.read(|cx| rows(desk.read(cx)).cloned().collect::<Vec<_>>());
    assert_eq!(all.first().map(|item| item.desk.as_str()), Some(PAY));
    assert!(all.windows(2).all(|pair| pair[0].at >= pair[1].at));
    let all_rows = all.iter().collect::<Vec<_>>();
    let shop = all.iter().filter(|item| item.desk == SHOP).collect::<Vec<_>>();
    let shop_tickets = shop.iter().copied().filter(|item| matches!(item.target, FeedTarget::Ticket { .. })).collect::<Vec<_>>();
    let tickets = all.iter().filter(|item| matches!(item.target, FeedTarget::Ticket { .. })).collect::<Vec<_>>();
    let prs = all.iter().filter(|item| matches!(item.target, FeedTarget::PullRequest { .. })).collect::<Vec<_>>();
    assert!(!shop_tickets.is_empty() && shop_tickets.len() < tickets.len());
    assert!(!prs.is_empty());
    frame(cx, handle, |window, cx| assert_rows(window, desk.read(cx), "All Desks", &all_rows));

    for (id, scope, expected) in [
        ("summary-scope", "This Desk", &shop),
        ("summary-kind-tickets", "This Desk", &shop_tickets),
        ("summary-scope", "All Desks", &tickets),
        ("summary-kind-prs", "All Desks", &prs),
    ] {
        click(cx, handle, id);
        frame(cx, handle, |window, cx| assert_rows(window, desk.read(cx), scope, expected));
    }
    const QUERY: &str = "no-left-column-matches-8b46";
    frame(cx, handle, |window, cx| {
        window.click("desk-filter", cx);
        window.input(QUERY, cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).ui.filter, QUERY);
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        assert_rows(window, desk.read(cx), "All Desks", &prs);
    });
    click(cx, handle, "summary-kind-all");
    frame(cx, handle, |window, cx| assert_rows(window, desk.read(cx), "All Desks", &all_rows));
}

#[gpui_kit::test]
fn this_desk_summary_shows_a_full_quota_for_each_kind(cx: &mut TestAppContext) {
    let (_, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    desk.update(cx, |desk, _| {
        let ticket =
            desk.summary.feed.items.iter().find(|item| matches!(&item.target, FeedTarget::Ticket { source, .. } if source.desk == SHOP)).unwrap().clone();
        let pr = desk.summary.feed.items.iter().find(|item| matches!(&item.target, FeedTarget::PullRequest { repo, .. } if repo == "shop")).unwrap().clone();
        let slack = FeedItem { kind: FeedKind::SlackMention, target: FeedTarget::Slack { channel_id: "room".into() }, ..ticket.clone() };
        let now = time::now();
        let mut sample = FeedRefresh::default();
        for (offset, item) in [pr, ticket, slack].into_iter().enumerate() {
            for id in 0..90 {
                sample.items.push(FeedItem { id: format!("{offset}-{id}"), at: now - (offset as i64 * 90 + id), ..item.clone() });
            }
        }
        desk.summary.scope = Scope::This;
        desk.summary_replace(sample, true);
        for (kind, expected) in [(Kind::Prs, 40), (Kind::Tickets, 40), (Kind::Slack, 40), (Kind::All, 120)] {
            desk.summary.kind = kind;
            let rows = desk.summary_rows();
            assert_eq!(rows.len(), expected);
            assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
        }
        desk.summary.scope = Scope::All;
        assert_eq!(desk.summary_rows().len(), 240);
    });
}

#[gpui_kit::test]
fn this_desk_scope_reprojects_shared_prs_after_membership_reload(cx: &mut TestAppContext) {
    let (mut config, backend) = demo::build().unwrap();
    let config_path = backend.config_path.clone();
    let (handle, desk) = open_with(cx, config.clone(), backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "summary-scope");
    click(cx, handle, "summary-kind-prs");
    let pay_pr = |item: &FeedItem| matches!(&item.target, FeedTarget::PullRequest { repo, pr_id: 12, .. } if repo == "pay");
    let global_ids = |desk: &HjDesk| desk.summary.feed.items.iter().map(|item| (item.id.clone(), item.target.clone())).collect::<Vec<_>>();
    let original = cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(desk.summary.feed.items.iter().any(pay_pr));
        assert!(!rows(desk).any(pay_pr));
        global_ids(desk)
    });
    for shared in [true, false] {
        let repos = &mut config.desk_mut(SHOP).unwrap().repos;
        if shared {
            repos.push("pay".into());
        } else {
            repos.retain(|repo| repo != "pay");
        }
        config.save(&config_path).unwrap();
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| desk.config_changed(Ok(Arc::new(config.clone())), window, cx));
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let desk = desk.read(cx);
            let configured = desk.desk().unwrap();
            assert_eq!(configured.name, SHOP);
            assert_eq!(configured.repos.iter().any(|repo| repo == "pay"), shared);
            assert_eq!(global_ids(desk), original, "membership did not change the global rows or navigation targets");
            assert_eq!(window.find("summary-scope").label(), Some("This Desk"));
            assert_eq!(rows(desk).any(pay_pr), shared, "This Desk must follow the newly installed repository membership");
            assert_card(window, 0, if shared { "#12" } else { "#7" });
        });
    }
}

fn click_card(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, target: &str, matches: impl Fn(&FeedTarget) -> bool) {
    frame(cx, handle, |window, cx| {
        let ix = rows(desk.read(cx)).position(|item| matches(&item.target)).expect("expected demo Summary target");
        assert_card(window, ix, target);
        window.click(format!("summary-item-{ix}"), cx);
    });
    cx.run_until_parked();
}

fn assert_ticket(desk: &HjDesk, desk_name: &str, key: &str) {
    assert_eq!(desk.desk().map(|desk| desk.name.as_str()), Some(desk_name));
    assert_eq!(desk.ui.selected, Some(Selection::TicketRow { key: TicketKey::parse(key).unwrap(), source: TrackerSource::new(desk_name, "jira") }));
}

fn assert_pr_detail(window: &mut Window) {
    assert_eq!(window.within("desk-tabs").find_by_label(PAY).selected(), Some(true));
    assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
    assert_eq!(window.find("graph-repository").label(), Some("pay"));
    assert_eq!(window.find("detail-pr-title").label(), Some("PAY-21 Retry refund webhooks safely"));
}

fn assert_highlighted_in_view(window: &mut Window, scroll: &'static str, id: &'static str) {
    let viewport = window.find(scroll).bounds();
    let row = window.find(id);
    assert!(row.visible() && row.bounds().top() >= viewport.top() && row.bounds().top() < viewport.bottom(), "target row {id} must start inside Detail");
    let marker = window.within(id).find("detail-comment-highlight");
    assert!(marker.visible());
    assert_eq!(marker.label(), Some("Highlighted"));
}

#[gpui_kit::test]
fn demo_cards_jump_to_the_comment_ticket_and_pull_request(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "summary-kind-tickets");
    let ticket_comment =
        |target: &FeedTarget| matches!(target, FeedTarget::Ticket { key, comment_id: Some(id), .. } if key.as_str() == DOCUMENT_KEY && id == "document-9");
    click_card(cx, handle, &desk, DOCUMENT_KEY, ticket_comment);
    frame(cx, handle, |window, cx| {
        assert_ticket(desk.read(cx), SHOP, DOCUMENT_KEY);
        assert_highlighted_in_view(window, "detail-ticket-scroll", "detail-comment-document-9");
        window.press("cmd-3", cx);
        window.press("home", cx);
    });
    // The same Summary jump follows the cached thread back down after scrolling away.
    click_card(cx, handle, &desk, DOCUMENT_KEY, ticket_comment);
    frame(cx, handle, |window, cx| {
        assert_highlighted_in_view(window, "detail-ticket-scroll", "detail-comment-document-9");
        desk.update(cx, |desk, cx| {
            let mut item = rows(desk).find(|item| ticket_comment(&item.target)).unwrap().clone();
            item.id = "abc-1-status-regression".into();
            item.kind = FeedKind::TicketStatus { status: "Done".into(), category: hj_desk_core::ticket::StatusCategory::Done };
            let FeedTarget::Ticket { comment_id, .. } = &mut item.target else { unreachable!() };
            *comment_id = None;
            let mut feed = (*desk.summary.feed).clone();
            feed.items.insert(0, item);
            desk.summary_replace(feed, true);
            cx.notify();
        });
    });
    let ticket_status = |target: &FeedTarget| matches!(target, FeedTarget::Ticket { key, comment_id: None, .. } if key.as_str() == DOCUMENT_KEY);
    click_card(cx, handle, &desk, DOCUMENT_KEY, ticket_status);
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        assert_ticket(desk, SHOP, DOCUMENT_KEY);
        assert!(window.try_find("detail-comment-highlight").is_none());
        assert!(!desk.summary_item_active(rows(desk).find(|item| ticket_comment(&item.target)).unwrap()));
        assert!(desk.summary_item_active(rows(desk).find(|item| ticket_status(&item.target)).unwrap()));
    });

    click_card(
        cx,
        handle,
        &desk,
        "PAY-19",
        |target| matches!(target, FeedTarget::Ticket { key, source, comment_id: None } if key.as_str() == "PAY-19" && source.desk == PAY),
    );
    frame(cx, handle, |window, cx| {
        assert_ticket(desk.read(cx), PAY, "PAY-19");
        assert_eq!(window.find("detail-ticket-title").label(), Some("Rounding in the VAT line"));
        assert!(window.try_find("detail-comment-highlight").is_none(), "a non-comment selection clears the spotlight");
        // The PR jump must independently cross from Shop, not inherit the Ticket's Desk.
        desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
    });
    cx.run_until_parked();
    click(cx, handle, "summary-kind-prs");
    cx.read(|cx| assert_eq!(desk.read(cx).desk().unwrap().name, SHOP));
    let pr_comment =
        |target: &FeedTarget| matches!(target, FeedTarget::PullRequest { repo, pr_id: 12, comment_id: Some(id), .. } if repo == "pay" && id == "retry-inline");
    click_card(cx, handle, &desk, "#12", pr_comment);
    frame(cx, handle, |window, cx| {
        assert_pr_detail(window);
        assert_eq!(desk.read(cx).ui.selected, Some(Selection::InRepo { repo: "pay".into(), kind: SelectionKind::PullRequest, name: "12".into() }));
        assert!(window.find("summary-pane").visible(), "docked Summary stays open after a jump");
        assert_highlighted_in_view(window, "detail-pr-scroll", "detail-pr-comment-retry-inline");
        assert_eq!(
            window.within("detail-pr-comment-retry-inline").find("detail-pr-comment-location").label(),
            Some("packages/checkout-billing-validation/src/validators/retry-policy-backoff.ts:48")
        );
        assert_eq!(
            desk.read(cx).detail.pr_comments().iter().map(|comment| comment.id.as_str()).collect::<Vec<_>>(),
            ["retry-replays", "retry-reproduce", "retry-inline"]
        );
    });
    click_card(cx, handle, &desk, "#12", pr_comment);
    frame(cx, handle, |window, _| assert_highlighted_in_view(window, "detail-pr-scroll", "detail-pr-comment-retry-inline"));
}

struct EditedPrComments {
    now: i64,
    detail_calls: Mutex<Vec<String>>,
}

impl EditedPrComments {
    fn comment(&self, id: u64, created: i64, updated: i64) -> Value {
        json!({"id":id,"created_at":time::iso_utc(created),"updated_at":time::iso_utc(updated),
            "user":{"login":"Lee"},"body":"Edited inline comment","path":"src/backoff.rs","line":48,
            "pull_request_url":"https://api.github.com/repos/o/pay/pulls/12"})
    }
}

impl Runner for EditedPrComments {
    fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        assert_eq!(cmd.program, "gh");
        let old = self.now - 90 * 86_400;
        let response = match cmd.args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            ["pr", "list", ..] => json!([{"number":12,"state":"OPEN","title":"PAY-21 Retry refund webhooks safely",
                "headRefName":"feature/PAY-21-refund-webhook-retries","baseRefName":"main","url":"https://github.com/o/pay/pull/12",
                "latestReviews":[{"state":"CHANGES_REQUESTED","submittedAt":time::iso_utc(self.now - 3600),"author":{"login":"Demo"}}]}]),
            ["api", "--hostname", "github.com", "user"] => json!({"login":"demo"}),
            ["api", endpoint] if endpoint.starts_with("repos/o/pay/pulls/comments?sort=updated") => {
                json!([self.comment(249, old, self.now - 180), self.comment(248, old, self.now - 360), self.comment(247, old, self.now - 540)])
            }
            ["api", "graphql", ..] => {
                self.detail_calls.lock().unwrap().push("graphql".into());
                json!({"data":{"repository":{"pullRequest":{"comments":{"nodes":[]}}}}})
            }
            ["api", endpoint] if endpoint.starts_with("repos/o/pay/pulls/12/comments?sort=created") => {
                let first = match endpoint.rsplit_once("page=").map(|(_, page)| page) {
                    Some("1") => 300,
                    Some("2") => 250,
                    _ => panic!("unexpected comment page: {endpoint}"),
                };
                self.detail_calls.lock().unwrap().push(format!("page:{first}"));
                json!((first..first + 50).rev().map(|id| self.comment(id, old + id as i64, old + id as i64)).collect::<Vec<_>>())
            }
            ["api", "--include", endpoint] if endpoint.starts_with("repos/o/pay/pulls/comments/") => {
                let id = endpoint.rsplit('/').next().unwrap().parse::<u64>().unwrap();
                let mut calls = self.detail_calls.lock().unwrap();
                let call = format!("id:{id}");
                let first = !calls.contains(&call);
                calls.push(call);
                let (code, status, body) = match id {
                    249 => (0, "200 OK", self.comment(249, old, self.now - 180)),
                    248 => (1, "404 Not Found", json!({"message":"Not Found"})),
                    247 if first => (1, "503 Service Unavailable", json!({"message":"Service Unavailable"})),
                    247 => (0, "200 OK", self.comment(247, old, self.now - 540)),
                    _ => panic!("unexpected comment ID: {id}"),
                };
                return Ok(Output { code, stdout: format!("HTTP/2.0 {status}\nContent-Type: application/json\r\n\r\n{body}"), stderr: String::new() });
            }
            _ => panic!("unexpected Github request: {cmd:?}"),
        };
        Ok(Output { code: 0, stdout: response.to_string(), stderr: String::new() })
    }
}

#[gpui_kit::test]
fn edited_old_pr_comment_jumps_with_one_exact_read_and_caches_the_result(cx: &mut TestAppContext) {
    let (config, mut backend) = demo::build().unwrap();
    let runner = Arc::new(EditedPrComments { now: time::now(), detail_calls: Mutex::default() });
    let reconnect = backend.reconnect.clone();
    let fake = runner.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut live = reconnect(config);
        live.forges.insert("pay".into(), Box::new(ReadOnlyForge::new(Box::new(Github::new(fake.clone(), "o", "pay")), "pay")));
        live
    });
    let (handle, desk) = open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    click(cx, handle, "summary-kind-prs");
    assert!(runner.detail_calls.lock().unwrap().is_empty());
    let old_comment = |target: &FeedTarget| matches!(target, FeedTarget::PullRequest { pr_id: 12, comment_id: Some(id), .. } if id == "249");
    let reads = ["graphql", "page:300", "page:250", "id:249"];
    for _ in 0..2 {
        click_card(cx, handle, &desk, "#12", old_comment);
        frame(cx, handle, |window, cx| {
            assert_highlighted_in_view(window, "detail-pr-scroll", "detail-pr-comment-249");
            let desk = desk.read(cx);
            let comments = desk.detail.pr_comments();
            assert_eq!(comments.len(), 101);
            assert_eq!(comments[0].id, "249");
            assert_eq!(desk.detail.summary_active_comment(), Some("249"));
        });
        assert_eq!(runner.detail_calls.lock().unwrap().as_slice(), reads);
    }
    // Turning to a non-comment card for this very PR must clear the target without a fresh read.
    let review = |target: &FeedTarget| matches!(target, FeedTarget::PullRequest { pr_id: 12, comment_id: None, .. });
    click_card(cx, handle, &desk, "#12", review);
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        assert_eq!(desk.ui.selected, Some(Selection::pull_request("pay".into(), 12)));
        assert!(window.try_find("detail-comment-highlight").is_none());
        assert!(!desk.summary_item_active(rows(desk).find(|item| old_comment(&item.target)).unwrap()));
        let item = rows(desk).find(|item| review(&item.target)).unwrap();
        assert!(matches!(item.kind, FeedKind::PrReview { .. }) && desk.summary_item_active(item));
    });
    assert_eq!(runner.detail_calls.lock().unwrap().as_slice(), reads);

    let deleted = |target: &FeedTarget| matches!(target, FeedTarget::PullRequest { pr_id: 12, comment_id: Some(id), .. } if id == "248");
    for _ in 0..2 {
        click_card(cx, handle, &desk, "#12", deleted);
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("detail-comment-highlight").is_none());
            assert_eq!(desk.read(cx).detail.summary_active_comment(), None);
            assert_eq!(window.find("desk-status-message").label(), Some("The selected pull request comment is unavailable"));
        });
        assert_eq!(runner.detail_calls.lock().unwrap().as_slice(), ["graphql", "page:300", "page:250", "id:249", "id:248"]);
    }

    let retry = |target: &FeedTarget| matches!(target, FeedTarget::PullRequest { pr_id: 12, comment_id: Some(id), .. } if id == "247");
    click_card(cx, handle, &desk, "#12", retry);
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).detail.summary_active_comment(), None);
        assert!(window.try_find("detail-comment-highlight").is_none());
        assert_eq!(window.find("desk-status-message").label(), Some("Could not load the selected pull request comment. Click the Summary card to retry."),);
    });
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert_eq!(runner.detail_calls.lock().unwrap().as_slice(), ["graphql", "page:300", "page:250", "id:249", "id:248", "id:247"]);
    for _ in 0..2 {
        click_card(cx, handle, &desk, "#12", retry);
        frame(cx, handle, |window, cx| {
            assert_highlighted_in_view(window, "detail-pr-scroll", "detail-pr-comment-247");
            assert_eq!(desk.read(cx).detail.pr_comments().len(), 101);
            assert_eq!(window.find("desk-status-message").label(), Some("Ready"));
        });
        assert_eq!(runner.detail_calls.lock().unwrap().as_slice(), ["graphql", "page:300", "page:250", "id:249", "id:248", "id:247", "id:247"]);
    }
}

// The startup connector rebuilds the Backend. Count at the actual feed-provider
// entry points of that rebuilt, fully offline Backend, rather than inferring from timestamps.
struct Counted<T> {
    inner: T,
    calls: Arc<AtomicUsize>,
    offline: Arc<AtomicBool>,
}

impl TicketProvider for Counted<fixture::Tickets> {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn search(&self, query: &str) -> anyhow::Result<Vec<Ticket>> {
        self.inner.search(query)
    }
    fn search_has_comment_count(&self) -> bool {
        self.inner.search_has_comment_count()
    }
    fn ticket(&self, key: &TicketKey) -> anyhow::Result<Ticket> {
        self.inner.ticket(key)
    }
    fn comments(&self, key: &TicketKey) -> anyhow::Result<Vec<Comment>> {
        self.inner.comments(key)
    }
    fn recent_comments(&self, scope: &RecentTicketScope, since: i64, limit: usize) -> anyhow::Result<Vec<TicketCommentEntry>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.inner.recent_comments(scope, since, limit)
    }
    fn add_comment(&self, _: &TicketKey, _: &str) -> anyhow::Result<()> {
        panic!("unexpected Tracker write")
    }
    fn transitions(&self, key: &TicketKey) -> anyhow::Result<Vec<Transition>> {
        self.inner.transitions(key)
    }
    fn transition(&self, _: &TicketKey, _: &str) -> anyhow::Result<()> {
        panic!("unexpected Tracker write")
    }
    fn assign_to_me(&self, _: &TicketKey) -> anyhow::Result<()> {
        panic!("unexpected Tracker write")
    }
    fn statuses(&self, project: &str) -> anyhow::Result<Vec<Status>> {
        self.inner.statuses(project)
    }
}

impl Forge for Counted<Box<dyn Forge>> {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn cached_account_id(&self) -> Option<&str> {
        self.inner.cached_account_id()
    }
    fn account_id(&self) -> Option<&str> {
        self.inner.account_id()
    }
    fn pull_requests(&self) -> anyhow::Result<Vec<PullRequest>> {
        self.inner.pull_requests()
    }
    fn recent_activity(&self, prs: &[PullRequest], since: i64, limit: usize, identity: &feed::SummaryIdentityLookup) -> anyhow::Result<Vec<PrActivity>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        anyhow::ensure!(!self.offline.load(Ordering::Relaxed), "fixture Forge offline");
        self.inner.recent_activity(prs, since, limit, identity)
    }
    fn create(&self, _: &NewPullRequest) -> anyhow::Result<PullRequest> {
        panic!("unexpected Forge write")
    }
    fn merge(&self, _: u64, _: MergeStrategy) -> anyhow::Result<()> {
        panic!("unexpected Forge write")
    }
    fn approve(&self, _: u64) -> anyhow::Result<()> {
        panic!("unexpected Forge write")
    }
    fn decline(&self, _: u64) -> anyhow::Result<()> {
        panic!("unexpected Forge write")
    }
    fn comment(&self, _: u64, _: &str) -> anyhow::Result<()> {
        panic!("unexpected Forge write")
    }
    fn compare_url(&self, source: &str, target: &str) -> String {
        self.inner.compare_url(source, target)
    }
}

#[gpui_kit::test]
fn persisted_feed_paints_before_connect_and_does_not_poll_when_idle(cx: &mut TestAppContext) {
    let (mut config, mut backend) = demo::build().unwrap();
    for project in config.desks.iter_mut().flat_map(|desk| &mut desk.projects) {
        project.deploys.clear();
    }
    config.save(&backend.config_path).unwrap();
    let mut snapshot = model::load(&config, &backend, Prs::Fetch);
    let now = time::now();
    let tickets = config
        .desks
        .iter()
        .map(|desk| {
            let view = &desk.views[0];
            (TrackerSource::new(&desk.name, &view.tracker), backend.trackers.search(&desk.name, &view.tracker, &view.query).unwrap())
        })
        .collect();
    model::feed::load_feed(
        &config,
        &backend,
        FeedRequest { active_desk: SHOP, tickets: &tickets, snapshot: &snapshot, previous: &FeedRefresh::default(), only: None, now },
    )
    .apply(&mut snapshot);
    // Unique titles prove the cards came from this run's two persisted files,
    // not an early refresh or independent seeding of the GPUI entity.
    for (desk, title) in [(SHOP, "Shop disk-only update"), (PAY, "Pay disk-only update")] {
        let item = snapshot.feed.iter_mut().find(|item| item.desk == desk).unwrap();
        item.title = title.into();
        model::save_cache(&backend.state_dir, &config, config.desk(desk).unwrap(), &snapshot, None).unwrap();
    }

    let tracker_calls = Arc::new(AtomicUsize::new(0));
    let forge_calls = Arc::new(AtomicUsize::new(0));
    let forge_offline = Arc::new(AtomicBool::new(false));
    let state_dir = backend.state_dir.clone();
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new({
        let (tracker_calls, forge_calls, forge_offline) = (tracker_calls.clone(), forge_calls.clone(), forge_offline.clone());
        move |config| {
            let mut backend = reconnect(config);
            let tracker = Arc::new(Counted {
                inner: fixture::Tickets::demo().with_document().with_demo_feed(now),
                calls: tracker_calls.clone(),
                offline: Arc::default(),
            });
            for desk in &config.desks {
                backend.trackers.connect_tracker(&desk.name, "jira", Ok(tracker.clone()));
            }
            backend.forges = std::mem::take(&mut backend.forges)
                .into_iter()
                .map(|(repo, inner)| (repo, Box::new(Counted { inner, calls: forge_calls.clone(), offline: forge_offline.clone() }) as Box<dyn Forge>))
                .collect();
            backend
        }
    });
    let delay = Duration::from_secs(10);
    let (handle, desk) = open_with(cx, config.clone(), backend, delay);
    let counts = || (tracker_calls.load(Ordering::Relaxed), forge_calls.load(Ordering::Relaxed));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        assert!(desk.session.is_none(), "connector must still be pending at the cached frame");
        for title in ["Pay disk-only update", "Shop disk-only update"] {
            let ix = rows(desk).position(|item| item.title == title).expect("cached card from each Desk");
            let card = window.find(format!("summary-item-{ix}"));
            assert!(card.label().is_some_and(|label| label.contains(title)), "{card:?}");
        }
        assert!(window.try_find("summary-loading").is_none());
    });
    assert_eq!(counts(), (0, 0));

    cx.executor().advance_clock(delay);
    wait_for_first_snapshot(cx, &desk);
    let before = counts();
    assert!(before.0 > 0 && before.1 > 0, "startup must exercise both provider probes: {before:?}");
    let settled = cx.read(|cx| {
        let pane = &desk.read(cx).summary;
        assert!(pane.queued.is_empty() && pane.task.is_none());
        pane.feed.clone()
    });
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_secs(30));
        cx.run_until_parked();
    }
    assert_eq!(counts(), before, "120 seconds of idle time must not issue any feed read");
    cx.read(|cx| {
        let pane = &desk.read(cx).summary;
        assert!(pane.queued.is_empty() && pane.task.is_none());
        assert!(Arc::ptr_eq(&pane.feed, &settled), "even a no-op feed refresh must not run on a timer");
    });

    // Snapshot publication uses an atomic rename. Hold the original files open
    // to prevent inode reuse and catch rewrites even within the same second.
    let files = fs::read_dir(state_dir.join("snapshot"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let file = File::open(&path).unwrap();
            (path, file)
        })
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 2);
    let before_snapshot = cx.read(|cx| desk.read(cx).snapshot.clone());
    let mut pump = |origin: Option<FeedOrigin>| {
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                match origin {
                    None => desk.summary_request_all(),
                    Some(origin) => desk.summary_request_origin(origin),
                }
                desk.pump_summary(window, cx);
            });
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let desk = desk.read(cx);
            assert!(desk.summary.queued.is_empty() && desk.summary.task.is_none());
            desk.snapshot.clone()
        })
    };
    let after_snapshot = pump(None);
    assert_eq!(counts(), before, "unchanged explicit Summary pump must not call providers");
    for (path, file) in files {
        assert_eq!(path.metadata().unwrap().ino(), file.metadata().unwrap().ino(), "unchanged explicit pump rewrote {path:?}");
    }
    assert!(Arc::ptr_eq(&after_snapshot, &before_snapshot), "unchanged explicit pump must not clone the live Snapshot");

    let desk = config.desk(SHOP).unwrap();
    let persisted = || model::load_cache(&state_dir, &config, desk).unwrap().data;
    for offline in [true, false] {
        forge_offline.store(offline, Ordering::Relaxed);
        let snapshot = pump(Some(FeedOrigin::Repo("shop".into())));
        let error = offline.then_some("fixture Forge offline");
        assert_eq!(snapshot.feed_problems.get("repo/shop").map(String::as_str), error);
        assert_eq!(persisted().feed_problems.get("repo/shop").map(String::as_str), error, "a real feed error and recovery must reach disk");
    }
    assert_eq!(counts(), (before.0, before.1 + 2));
}

#[gpui_kit::test]
fn empty_summary_distinguishes_unconnected_filtered_and_expired_history(cx: &mut TestAppContext) {
    let (mut config, backend) = demo::build().unwrap();
    // Pay still has a local Repository, so the separate Desk setup page does not
    // hide the Summary. Only Shop's pull-request activity is available.
    for desk in &mut config.desks {
        desk.trackers.clear();
        desk.views.clear();
        desk.projects.clear();
    }
    config.repos.iter_mut().find(|repo| repo.id == "pay").unwrap().forge = None;
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);

    click(cx, handle, "summary-kind-tickets");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-empty-reset").label(), Some("Show all updates"));
        assert!(window.try_find("summary-list").is_none());
        window.click("summary-empty-reset", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_card(window, 0, "#7");
        assert!(window.try_find("summary-empty").is_none());
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
    });
    cx.run_until_parked();
    click(cx, handle, "summary-scope");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-empty-connect").label(), Some("Connect"));
        assert!(window.try_find("summary-list").is_none());
        window.click("summary-empty-connect", cx);
        assert!(window.has_active_dialog(cx));
        window.render_frame(cx);
        window.click("settings-close", cx);
        desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_card(window, 0, "#7");
        desk.update(cx, |desk, cx| {
            // Keep a real demo activity but timestamp it just outside the model's
            // retention window. Run the production Snapshot-to-Summary conversion.
            let mut expired = rows(desk).next().unwrap().clone();
            expired.at = feed::since(time::now()) - 1;
            let snapshot = Snapshot { feed: vec![expired], ..Snapshot::default() };
            let feed = FeedRefresh::from_snapshot(&snapshot, desk.presentation_config().unwrap());
            desk.summary_replace(feed, false);
            cx.notify();
        });
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("summary-empty-refresh").label(), Some("Refresh"));
        assert!(window.try_find("summary-list").is_none());
        let message = window.find("summary-empty-message");
        assert!(message.visible());
        assert_eq!(message.label(), Some("No updates in the last 14 days."));
    });
}
