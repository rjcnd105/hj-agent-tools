//! The Herdr event feed owns the agent and space facts in the visible snapshot.

use super::HjDesk;
use crate::model;
use gpui_kit::{AppContext as _, Context, Task, Window};
use hj_desk_core::action::ViewOp;
use hj_desk_core::diff::{self, Rev, Scope};
use hj_desk_core::herdr::{self, Event, Terminal};
use hj_desk_core::run::Runner;
use smol::{channel, future, stream::StreamExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) struct HerdrLink {
    refresh_spaces: channel::Sender<()>,
    _task: Task<()>,
}

impl HerdrLink {
    pub(super) fn refresh_spaces(&self) {
        let _ = self.refresh_spaces.try_send(());
    }

    pub(super) fn start(runner: Arc<dyn Runner>, window: &Window, cx: &Context<HjDesk>) -> Self {
        let (refresh_spaces, requests) = channel::bounded(1);
        let task = cx.spawn_in(window, async move |desk, cx| {
            let mut delay = Duration::from_secs(1);
            let mut terminals = Vec::new();
            let mut spaces = Vec::new();
            loop {
                let began = Instant::now();
                let connection = runner.clone();
                let (listing, stream, layout) = cx
                    .background_spawn(async move {
                        let listing = model::read_herdr(connection.as_ref());
                        let stream = herdr::events(connection.as_ref());
                        let layout = model::read_herdr_spaces(connection.as_ref());
                        (listing, stream, layout)
                    })
                    .await;
                // The listing is a fallback; the stream's first fact is the atomic
                // snapshot plus all subsequent events, so the gap can't lose an update.
                let listing_problem = match listing {
                    Ok(listing) => {
                        terminals = listing;
                        None
                    }
                    Err(err) => Some(format!("{err:#}")),
                };
                spaces = layout.unwrap_or(spaces);
                let problem = match stream {
                    Ok(mut stream) => {
                        enum Input {
                            Event(Option<std::io::Result<String>>),
                            Layout,
                        }
                        let mut first = true;
                        loop {
                            let input = future::race(async { Input::Event(stream.next().await) }, async {
                                let _ = requests.recv().await;
                                Input::Layout
                            })
                            .await;
                            let mut inbox_event = None;
                            let mut draft_event = None;
                            let mut review_event = None;
                            let mut review_snapshot = false;
                            let refresh_layout = match input {
                                Input::Layout => {
                                    if first {
                                        continue;
                                    }
                                    true
                                }
                                Input::Event(Some(Ok(line))) => match herdr::parse_event(&line) {
                                    Ok(Some(event)) => {
                                        let initial = matches!(event, Event::Initial(_));
                                        review_snapshot = initial;
                                        review_event = match &event {
                                            Event::Created(terminal) => Some((terminal.address.clone(), false)),
                                            Event::Status(address, _) | Event::Labels(address, _) | Event::State(address, _) => Some((address.clone(), false)),
                                            Event::Remove(address) => Some((address.clone(), true)),
                                            Event::Initial(_) | Event::Turn(_, _) => None,
                                        };
                                        inbox_event = match &event {
                                            Event::Status(address, _) => Some((address.clone(), true)),
                                            Event::Turn(address, _) => Some((address.clone(), false)),
                                            _ => None,
                                        };
                                        // Event::apply reports layout changes, not status changes.
                                        let old_status = inbox_event.as_ref().filter(|(_, status)| *status).and_then(|(address, _)| {
                                            terminals.iter().find(|terminal| &terminal.address == address).map(|terminal| terminal.status.clone())
                                        });
                                        let changed = event.apply(&mut terminals);
                                        if let Some((address, true)) = &inbox_event
                                            && let Some(old_status) = old_status
                                            && terminals.iter().any(|terminal| &terminal.address == address && terminal.status != old_status)
                                        {
                                            draft_event = Some(address.clone());
                                        }
                                        // Already refreshed alongside the bootstrap listing.
                                        changed && !(first && initial)
                                    }
                                    Ok(None) => continue,
                                    Err(err) => break format!("{err:#}"),
                                },
                                Input::Event(Some(Err(err))) => break format!("could not read hc events: {err}"),
                                Input::Event(None) => break listing_problem.filter(|_| first).unwrap_or_else(|| "hc events stream ended".into()),
                            };
                            first = false;
                            if refresh_layout {
                                let connection = runner.clone();
                                if let Ok(layout) = cx.background_spawn(async move { model::read_herdr_spaces(connection.as_ref()) }).await {
                                    spaces = layout;
                                }
                            }
                            if desk
                                .update_in(cx, |desk, window, cx| {
                                    desk.apply_herdr(&terminals, &spaces, None, window, cx);
                                    if let Some(address) = draft_event {
                                        desk.refresh_terminal_draft(&address, window, cx);
                                    }
                                    if review_snapshot {
                                        desk.sync_review_terminals(window, cx);
                                    } else if let Some((address, removed)) = &review_event {
                                        if *removed {
                                            desk.review_terminal_removed(address, window, cx);
                                        } else {
                                            desk.refresh_review_terminal(address, window, cx);
                                        }
                                    }
                                    if let Some((address, status_event)) = inbox_event {
                                        desk.refresh_inbox_terminal(&address, status_event, window, cx);
                                    }
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                    Err(err) => format!("{err:#}"),
                };
                if desk.update_in(cx, |desk, window, cx| desk.apply_herdr(&terminals, &spaces, Some(&problem), window, cx)).is_err() {
                    return;
                }
                if began.elapsed() >= Duration::from_secs(30) {
                    delay = Duration::from_secs(1);
                }
                cx.background_executor().timer(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        });
        Self { refresh_spaces, _task: task }
    }
}

impl HjDesk {
    fn refresh_terminal_draft(&mut self, address: &str, window: &Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.snapshot.terminals.iter().find(|terminal| terminal.address == address) else { return };
        let found = self
            .snapshot
            .envs
            .iter()
            .flat_map(|env| env.worktrees.iter().filter(|tree| !tree.prunable && terminal.is_in(&tree.path)).map(|tree| (&env.id, &tree.path)))
            .max_by_key(|(_, path)| path.components().count());
        if let Some((repo, path)) = found {
            self.read_worktree_draft(repo.clone(), path.clone(), window, cx);
        }
    }

    pub(super) fn refresh_selected_draft(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(scope) = self.visible_review_scope().cloned().or_else(|| self.changes_selection()) else { return };
        match scope.source {
            Scope::Draft { dir } | Scope::Compare { new: Rev::Worktree(dir), .. } => self.read_worktree_draft(scope.repo, dir, window, cx),
            _ => {}
        }
    }

    fn read_worktree_draft(&mut self, repo: String, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        self.refresh_review_worktrees(window, cx, |subject, dir| subject.repo == repo && dir == path);
        let Some(session) = self.session.as_ref() else { return };
        let runner = session.backend.runner.clone();
        let revision = self.session_revision;
        let previous = self.snapshot.draft(&repo, &path).cloned();
        let dir = path.clone();
        self.draft_reads.insert(
            path,
            cx.spawn_in(window, async move |desk, cx| {
                let read_dir = dir.clone();
                let stat = cx.background_spawn(async move { diff::draft_stat(runner.as_ref(), &read_dir) }).await;
                let _ = desk.update_in(cx, |desk, window, cx| {
                    desk.draft_reads.remove(&dir);
                    let Ok(stat) = stat else { return };
                    if revision != desk.session_revision
                        || !desk.snapshot.repo_env(&repo).is_some_and(|env| env.worktrees.iter().any(|tree| tree.path == dir))
                        || desk.snapshot.draft(&repo, &dir) != previous.as_ref()
                        || !model::Snapshot::replace_draft(&mut desk.snapshot, &repo, &dir, stat)
                    {
                        return;
                    }
                    desk.sync_graph(cx);
                    let desks = desk
                        .session
                        .as_ref()
                        .into_iter()
                        .flat_map(|session| &session.config.desks)
                        .filter(|desk| desk.repos.contains(&repo))
                        .map(|desk| desk.name.clone())
                        .collect();
                    desk.schedule_snapshot_cache(desks, cx);
                    if desk.visible_review_scope().is_some_and(
                        |scope| matches!(&scope.source, Scope::Draft { dir: open } | Scope::Compare { new: Rev::Worktree(open), .. } if open == &dir),
                    ) {
                        desk.reload_visible_changes(window, cx);
                    }
                    cx.notify();
                });
            }),
        );
    }

    pub(super) fn apply_herdr(&mut self, terminals: &[Terminal], spaces: &[herdr::Space], error: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if error.is_some() {
            self.review_stream_disconnected();
        }
        if let Some(error) = error
            && self.inbox.initialized
        {
            if self.snapshot.herdr_error.as_deref() != Some(error) {
                self.mark_herdr_cache_dirty(terminals, Some(error));
                Arc::make_mut(&mut self.snapshot).herdr_error = Some(error.to_owned());
                self.pause_inbox_reads();
                self.rebuild(window, cx);
            }
            return;
        }
        let recovered = error.is_none() && self.snapshot.herdr_error.is_some();
        let first_herdr_snapshot = error.is_none() && !self.inbox.initialized;
        if first_herdr_snapshot {
            self.inbox.initialized = true;
        }
        let terminals_changed = self.snapshot.terminals != terminals;
        if !terminals_changed && self.snapshot.herdr_spaces == spaces && self.snapshot.herdr_error.as_deref() == error {
            // A valid empty first snapshot also establishes the notification baseline.
            if error.is_none() && self.blocked.is_none() {
                Self::notify_blocked(&self.snapshot, &mut self.blocked, window, cx);
            }
            if first_herdr_snapshot {
                self.sync_needs_you(window, cx);
            }
            return;
        }
        if !first_herdr_snapshot
            && !recovered
            && error.is_none()
            && self.snapshot.herdr_spaces == spaces
            && let Some(changed) = self.snapshot.terminal_activity_changes(terminals)
        {
            if let Some(session) = self.session.as_ref() {
                self.herdr_cache_dirty.extend(self.snapshot.terminal_activity_cache_changes(terminals, &changed, &session.config));
            }
            let detail_changed = self.selected_agent_detail_changed(terminals);
            self.update_view_agents(terminals, cx);
            let changes = Arc::make_mut(&mut self.snapshot).apply_terminal_activity(terminals, changed);
            let filter_changed = self.desk().is_some_and(|desk| {
                changes.iter().filter_map(|change| Some((change, &self.snapshot.items[change.item?]))).any(|(change, item)| {
                    desk.repos.contains(&item.repo)
                        && model::terminal_activity_changes_work_filter(&self.ui, item, &change.previous, &self.snapshot.terminals[change.terminal])
                })
            });
            if filter_changed {
                // Status is searchable: only Work changes when a row enters or leaves the filter.
                let rows = self.desk_work_rows();
                self.work.replace_rows(rows, &self.ui, &self.snapshot, true);
            } else {
                self.work.patch_terminal_activity(&changes, &self.snapshot);
            }
            Self::notify_blocked(&self.snapshot, &mut self.blocked, window, cx);
            self.sync_needs_you(window, cx);
            if detail_changed {
                self.ensure_detail(window, cx);
            }
            cx.notify();
            return;
        }
        self.mark_herdr_cache_dirty(terminals, error);
        let detail_changed = terminals_changed && (self.selected_agent_detail_changed(terminals) || self.live_agent_detail_changed(terminals));
        if terminals_changed {
            self.update_view_agents(terminals, cx);
        }
        let snapshot = Arc::make_mut(&mut self.snapshot);
        if terminals_changed {
            #[cfg(test)]
            {
                self.herdr_relinks += 1;
            }
            snapshot.set_terminals(terminals);
        }
        snapshot.herdr_spaces = spaces.to_vec();
        snapshot.herdr_error = error.map(str::to_owned);
        Self::notify_blocked(snapshot, &mut self.blocked, window, cx);
        self.sync_needs_you(window, cx);
        if recovered {
            self.refresh_inbox_screens(window, cx);
        }
        self.rebuild(window, cx);
        if detail_changed {
            self.reload_detail(window, cx);
        }
    }

    fn mark_herdr_cache_dirty(&mut self, terminals: &[Terminal], error: Option<&str>) {
        let Some(session) = self.session.as_ref() else { return };
        if self.snapshot.herdr_error.as_deref() != error {
            self.herdr_cache_dirty.extend(session.config.desks.iter().map(|desk| desk.name.clone()));
        } else {
            self.herdr_cache_dirty.extend(self.snapshot.terminal_cache_changes(terminals, &session.config));
        }
    }

    /// Entry point for Herdr's future focus-following mod. Paths name exact worktree roots.
    #[allow(dead_code, reason = "The N3 Herdr mod will call this entry point")]
    pub fn select_work_item_by_folder(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(item) = self.snapshot.items.iter().find(|item| item.worktree_path().is_some_and(|folder| folder == path)) else { return false };
        let (repo, branch) = (item.repo.clone(), item.branch.clone());
        self.reveal_branch(&repo, branch, window, cx)
    }

    /// Select a branch in Work and the Graph, switching to a Desk that holds its Repository.
    pub(super) fn reveal_branch(&mut self, repo: &str, branch: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(session) = &self.session else { return false };
        let Some(settings) = session.config.repo(repo) else { return false };
        let desk = self.desk().filter(|desk| settings.in_desk(desk)).or_else(|| session.config.desks.iter().find(|desk| settings.in_desk(desk)));
        let Some(desk) = desk.map(|desk| desk.name.clone()) else { return false };
        self.switch_desk(&desk, window, cx);
        self.apply_view(repo, ViewOp::Reveal(branch), window, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{DemoRunner, MAIL, PAGING};
    use crate::tests::{open_demo_with_refs_visible, wait_for_first_snapshot};
    use gpui_kit::{AnyWindowHandle, Entity, SharedString, TestAppContext, test::TestWindowExt as _};
    use hj_desk_core::config::Config;
    use serde_json::json;

    fn demo_runner(cx: &TestAppContext, desk: &Entity<HjDesk>) -> Arc<DemoRunner> {
        cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone())
    }

    fn configure_only_pi(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>) {
        let config_path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
        let mut config = Config::load(&config_path).unwrap();
        config.agents.retain(|agent| agent.name == "pi");
        config.save(&config_path).unwrap();
        cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(model::RefreshKind::Reload, window, cx))).unwrap();
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn draft_numbers_renew_on_a_herdr_status_event_and_not_on_a_timer(cx: &mut TestAppContext) {
        use std::io::Write as _;

        let (handle, desk) = open_demo_with_refs_visible(cx);
        wait_for_first_snapshot(cx, &desk);
        let runner = demo_runner(cx, &desk);
        let path = cx.read(|cx| desk.read(cx).snapshot.item("shop", MAIL).unwrap().worktree.as_ref().unwrap().path.clone());
        let id = format!("work-draft-shop-{MAIL}");
        let git_count = || runner.commands().iter().filter(|cmd| cmd.program == "git").count();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(id.clone()).label(), Some("2 files +3 −0"));
        })
        .unwrap();
        let before_idle = git_count();
        writeln!(std::fs::OpenOptions::new().append(true).open(path.join("README.md")).unwrap(), "New from the agent.").unwrap();
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(git_count(), before_idle);
        runner.emit(json!({"method":"event","params":{"type":"status","terminal":"demo-agent","data":{"status":{"app":"pi","state":"working"}}}}));
        cx.run_until_parked();
        assert!(git_count() > before_idle);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(id).label(), Some("2 files +4 −0"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn unchanged_draft_reads_keep_the_shared_snapshot_and_write_no_cache(cx: &mut TestAppContext) {
        use std::os::unix::fs::MetadataExt as _;

        let (handle, desk) = open_demo_with_refs_visible(cx);
        wait_for_first_snapshot(cx, &desk);
        cx.run_until_parked();
        let (before, state) = cx.read(|cx| {
            let desk = desk.read(cx);
            (desk.snapshot.clone(), desk.session.as_ref().unwrap().backend.state_dir.clone())
        });
        let caches: Vec<_> = std::fs::read_dir(state.join("snapshot"))
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (std::fs::File::open(&path).unwrap(), path)
            })
            .collect();
        assert!(!caches.is_empty());
        let clean = before.repo_env("shop").unwrap().path.clone();
        let dirty = before.item("shop", MAIL).unwrap().worktree_path().unwrap().clone();
        assert!(before.draft("shop", &clean).is_none());
        assert!(before.draft("shop", &dirty).is_some());
        for path in [clean, dirty] {
            cx.update_window(handle, |_, window, cx| {
                desk.update(cx, |desk, cx| desk.read_worktree_draft("shop".into(), path, window, cx));
            })
            .unwrap();
            cx.run_until_parked();
            cx.read(|cx| {
                let desk = desk.read(cx);
                assert!(desk.draft_reads.is_empty());
                assert!(Arc::ptr_eq(&desk.snapshot, &before), "an unchanged Draft read must retain the Snapshot");
            });
        }
        assert!(caches.iter().all(|(old, path)| old.metadata().unwrap().ino() == path.metadata().unwrap().ino()), "no cache may be replaced");
    }

    #[gpui_kit::test]
    fn fake_herdr_events_update_work_badges_without_an_hc_ls_tick(cx: &mut TestAppContext) {
        let (handle, desk) = open_demo_with_refs_visible(cx);
        wait_for_first_snapshot(cx, &desk);
        let runner = demo_runner(cx, &desk);
        let row = "work-agent-shop-demo-agent";
        let git_ref_reads = || runner.commands().iter().filter(|cmd| cmd.program == "git" && cmd.args.iter().any(|arg| arg == "for-each-ref")).count();
        let before = git_ref_reads();
        assert!(before > 0, "initial Git snapshot was loaded");
        for status in ["working", "blocked"] {
            runner.emit(json!({"method":"event","params":{"type":"status","terminal":"demo-agent","data":{"status":{"app":"pi","state":status}}}}));
            // No clock advancement: only the event may update the visible badge.
            cx.run_until_parked();
            assert_eq!(git_ref_reads(), before, "Herdr events do not request a Git snapshot refresh");
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find(row).label().unwrap().ends_with(status));
            })
            .unwrap();
        }
        for _ in 0..4 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        let commands = runner.commands();
        for expected in [herdr::list_terminals_cmd(), herdr::events_cmd()] {
            assert_eq!(commands.iter().filter(|cmd| **cmd == expected).count(), 1, "{} is not polled", expected.display());
        }
    }

    fn click_work_menu(cx: &mut TestAppContext, handle: AnyWindowHandle, branch: &str, label: &str) {
        let row = SharedString::from(format!("work-item-shop-{branch}"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(row, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let mut popup = window.within("popup-menu");
            let item = popup.find_by_label(label);
            popup.click(item.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn submit_menu_form(cx: &mut TestAppContext, handle: AnyWindowHandle) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("menu-form-submit", cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn git_agents_for_two_work_items_reuse_the_live_repository_space_without_focusing_it(cx: &mut TestAppContext) {
        let (handle, desk) = open_demo_with_refs_visible(cx);
        wait_for_first_snapshot(cx, &desk);
        configure_only_pi(cx, handle, &desk);
        let runner = demo_runner(cx, &desk);
        let (main, mail) = cx.read(|cx| {
            let desk = desk.read(cx);
            let main = desk.session.as_ref().unwrap().config.repo("shop").unwrap().path.clone();
            let mail = desk.snapshot.items.iter().find(|item| item.branch == MAIL).unwrap().worktree_path().unwrap().clone();
            (main, mail)
        });
        runner.add_herdr_space("demo-repo", main.clone());
        let before = runner.commands().len();
        for branch in [MAIL, PAGING] {
            click_work_menu(cx, handle, branch, "Git with Agent…");
            submit_menu_form(cx, handle);
        }
        let commands = runner.commands();
        let layout_writes: Vec<_> = commands[before..].iter().filter(|cmd| cmd.program == "herdr-app" && cmd.args[0] == "do").collect();
        assert_eq!(layout_writes.len(), 2, "no space changes or focus: {layout_writes:?}");
        for (command, branch) in layout_writes.iter().zip([MAIL, PAGING]) {
            assert_eq!(command.args[1], "tab.new");
            let args: serde_json::Value = serde_json::from_str(&command.args[2]).unwrap();
            assert_eq!(args["space"], "demo-mail", "the live Worktree beats the empty space with a matching folder");
            assert_eq!(args["name"], branch);
            assert_eq!(args["focus"], false);
            // A branch without a worktree is read from the repository's own checkout; none is created.
            assert_eq!(Path::new(args["folder"].as_str().unwrap()), if branch == MAIL { &mail } else { &main });
            let task = args["task"].as_str().unwrap();
            for text in [format!("Target: {branch} (local branch)"), "## Graph".into(), "None yet. Reply only \"Ready.\"".into()] {
                assert!(task.contains(&text), "missing {text:?}:\n{task}");
            }
        }
        for (tab, branch, ticket) in [(2, MAIL, "ABC-136"), (3, PAGING, "ABC-140")] {
            assert!(commands.contains(&hj_desk_core::run::Cmd::new("hc").args([
                "label",
                &format!("demo-mail-tab-{tab}-agent"),
                &format!("hj-desk.branch={branch}"),
                &format!("hj-desk.tickets={ticket}"),
            ])));
        }
        assert!(!commands[before..].iter().any(|cmd| *cmd == herdr::raise_cmd()));
        click_work_menu(cx, handle, MAIL, "Open in Herdr");
        let commands = runner.commands();
        assert!(commands.contains(&hj_desk_core::run::Cmd::new("herdr-app").args(["do", "tab.select", "--id", "demo-mail-tab-2"])));
        assert!(commands.contains(&herdr::raise_cmd()));
    }

    #[gpui_kit::test]
    fn start_with_agent_on_a_branch_builds_its_missing_worktree_and_repository_space(cx: &mut TestAppContext) {
        let (handle, desk) = open_demo_with_refs_visible(cx);
        wait_for_first_snapshot(cx, &desk);
        configure_only_pi(cx, handle, &desk);
        let runner = demo_runner(cx, &desk);
        let main = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().config.repo("shop").unwrap().path.clone());
        runner.clear_herdr_spaces();
        click_work_menu(cx, handle, PAGING, "Start with Agent…");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("start-auto-mode").is_none(), "the branch is fixed, so there is no Work mode");
            assert_eq!(window.find("start-auto-worktree").description(), Some("This branch gets its own worktree"));
            window.click("start-auto-agent-pi", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("start-auto-submit", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let commands = runner.commands();
        let writes: Vec<_> = commands.iter().filter(|cmd| cmd.program == "herdr-app" && cmd.args[0] == "do").collect();
        assert_eq!(writes.iter().map(|cmd| cmd.args[1].as_str()).collect::<Vec<_>>(), ["space.new", "tab.new"]);
        let space: serde_json::Value = serde_json::from_str(&writes[0].args[2]).unwrap();
        assert_eq!(space, json!({"name":"shop","folder":main,"focus":false}));
        let args: serde_json::Value = serde_json::from_str(&writes[1].args[2]).unwrap();
        assert_eq!(args["space"], "demo-space-1");
        assert!(Path::new(args["folder"].as_str().unwrap()).join("src/paging.ts").is_file());
        assert_eq!(args["argv"], json!(["pi"]));
        assert_eq!(args["focus"], false);
        let packet = args["task"].as_str().unwrap();
        assert!(packet.contains(&format!("Work on the existing branch `{PAGING}` in its own worktree")), "{packet}");
        assert!(packet.contains("**ABC-140**: Product list paging skips a row"), "{packet}");
        cx.read(|cx| {
            let desk = desk.read(cx);
            let space = desk.snapshot.herdr_spaces.iter().find(|space| space.id == "demo-space-1").unwrap();
            assert_eq!(space.tabs.iter().map(|tab| tab.id.as_str()).collect::<Vec<_>>(), ["demo-space-1-shell", "demo-space-1-tab-2"]);
        });
    }

    #[gpui_kit::test]
    fn focusing_a_herdr_folder_selects_its_work_item_even_in_another_tab(cx: &mut TestAppContext) {
        let (handle, desk) = open_demo_with_refs_visible(cx);
        wait_for_first_snapshot(cx, &desk);
        let (folder, row) = cx.read(|cx| {
            let item = desk.read(cx).snapshot.items.iter().find(|item| item.repo == "pay" && item.is_detached()).unwrap();
            (item.worktree_path().unwrap().clone(), SharedString::from(format!("work-item-pay-{}", item.branch)))
        });
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                assert!(!desk.select_work_item_by_folder(&folder.join("src"), window, cx));
                assert!(desk.select_work_item_by_folder(&folder, window, cx));
            });
            window.render_frame(cx);
            assert_eq!(window.find(row).selected(), Some(true));
        })
        .unwrap();
    }
}
