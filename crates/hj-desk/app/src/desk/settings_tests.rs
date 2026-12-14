use super::*;
use gpui_kit::{AnyWindowHandle, ScrollDelta, TestAppContext, point, size, test::TestWindowExt as _};
use serde_json::{Value, json};
use std::cell::Cell;
use std::time::Duration;

type DeployPress = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

// GPUI's headless test window cannot dispatch an AccessKit request. Capture
// the registered callback so this regression exercises the same action body.
#[derive(Default)]
pub(super) struct DeployPressProbe(pub(super) std::cell::RefCell<Option<DeployPress>>);
impl gpui_kit::Global for DeployPressProbe {}

thread_local! {
    pub(super) static VALIDATIONS: Cell<usize> = const { Cell::new(0) };
}

fn open(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("cmd-,", cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn edit(window: &mut Window, cx: &mut App, id: &'static str, text: &str) {
    window.click(id, cx);
    window.press("cmd-a", cx);
    window.press("backspace", cx);
    if !text.is_empty() {
        window.input(text, cx);
    }
}

fn assert_clean_footer(window: &Window) {
    assert_eq!(window.find("settings-close").label(), Some("Close"));
    assert!(window.try_find("settings-cancel").is_none());
    assert!(window.try_find("settings-save").is_none());
}

fn settings_file(cx: &TestAppContext, desk: &Entity<HjDesk>) -> PathBuf {
    cx.read(|cx| desk.read(cx).config_path.clone().unwrap())
}

fn reveal_setting(window: &mut Window, cx: &mut App, id: &'static str) {
    let viewport = window.find("settings-draft").bounds();
    let field = window.find(id).bounds();
    if field.top() < viewport.top() || field.bottom() > viewport.bottom() {
        let dy = viewport.center().y - field.center().y;
        window.scroll("settings-draft", ScrollDelta::Pixels(point(px(0.), dy)), cx);
        window.render_frame(cx);
    }
}

#[gpui_kit::test]
fn one_desk_uses_a_jira_view_and_a_linear_view(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let mut config = Config::load(&path).unwrap();
    let shop = config.desk_mut(crate::demo::SHOP).unwrap();
    shop.upsert_tracker("linear".into(), Tracker::Linear { workspace: "demo".into() });
    shop.projects.push(Project { key: "XYZ".into(), tracker: "linear".into(), ..Project::default() });
    shop.views[0].query = "ABC".into();
    shop.views[1] = View {
        id: "xyz".into(),
        name: "XYZ cycles".into(),
        tracker: "linear".into(),
        query: r#"{"team":{"key":{"eq":"XYZ"}}}"#.into(),
        group_by: GroupBy::Sprint,
    };
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("tickets-row-ABC-134").label(), Some("ABC-134: Fix login redirect loop, 할 일"));
        assert!(window.try_find("tickets-row-XYZ-12").is_none());
        let mut views = window.within("tickets-views");
        let xyz = views.find_by_label("XYZ cycles");
        views.click(xyz.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        assert_eq!(window.find("tickets-row-XYZ-12").label(), Some("XYZ-12: Add unified customer search, In Progress"));
        window.find("tickets-group-Cycle 9");
        desk.update(cx, |desk, cx| desk.open_settings(Section::Connections, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-connect-jira").label(), Some("Jira · example.atlassian.net (jira)"));
        assert_eq!(window.find("settings-connect-linear").label(), Some("Linear · demo (linear)"));
        for (id, label, value) in [
            ("settings-project-ABC-tracker", "Tracker for ABC", "Jira · example.atlassian.net (jira)"),
            ("settings-project-XYZ-tracker", "Tracker for XYZ", "Linear · demo (linear)"),
        ] {
            let tracker = window.find(id);
            assert_eq!(tracker.label(), Some(label));
            assert_eq!(tracker.value(), Some(value));
        }
        reveal_setting(window, cx, "settings-project-XYZ-tracker");
        window.within("settings-project-XYZ-tracker").click("input", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let options = window.find_all("settings-option");
        let labels: Vec<_> = options.iter().filter(|option| option.visible()).filter_map(|option| option.label()).collect();
        assert_eq!(labels, ["Jira · example.atlassian.net (jira)", "Linear · demo (linear)"]);
        window.press("escape", cx);
        window.click("settings-nav-views", cx);
        window.render_frame(cx);
        window.click("settings-views-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-views-1-tracker").value(), Some("Linear · demo (linear)"));
        assert_eq!(window.within("settings-views-1-query").find_by_label("Query").value(), Some(r#"{"team":{"key":{"eq":"XYZ"}}}"#));
    })
    .unwrap();
}

#[gpui_kit::test]
fn add_linear_connects_a_second_tracker_without_retargeting_existing_rows(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let before = Config::load(&path).unwrap();
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.runner.clone());
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings(Section::Connections, window, cx));
        window.render_frame(cx);
        window.click("settings-trackers-add-linear", cx);
        window.render_frame(cx);
        reveal_setting(window, cx, "settings-connect-linear-workspace");
        edit(window, cx, "settings-connect-linear-workspace", "demo");
        reveal_setting(window, cx, "settings-connect-linear-token");
        assert_eq!(window.find("settings-connect-linear-token").role(), Some(Role::PasswordInput));
        edit(window, cx, "settings-connect-linear-token", "test-api-key");
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let mut expected = before;
    expected.desk_mut(crate::demo::SHOP).unwrap().upsert_tracker("linear".into(), Tracker::Linear { workspace: "demo".into() });
    assert_eq!(Config::load(&path).unwrap(), expected);
    assert_eq!(hj_desk_providers::secret::kept(runner.as_ref(), "LINEAR_API_KEY@demo").as_deref(), Some("test-api-key"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-connect-linear-status").label(), Some("Connected · demo"));
        assert!(window.try_find("settings-connect-linear-token").is_none());
        assert_clean_footer(window);
    })
    .unwrap();
}

#[gpui_kit::test]
fn shortcut_opens_all_seven_sections(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.render_frame(cx);
        window.find("settings-branch-prefix");
        window.press("up", cx);
        window.render_frame(cx);
        window.find("settings-commit-template");
    })
    .unwrap();
    for (section, fields) in [
        ("settings-nav-commit", &["settings-commit-template", "settings-commit-instructions", "settings-generator-claude"][..]),
        ("settings-nav-branch", &["settings-branch-prefix", "settings-branch-separator", "settings-branch-slug-max"]),
        ("settings-nav-repos", &["settings-repos-0-base", "settings-repos-0-server-url"]),
        ("settings-nav-views", &["settings-views-0-name", "settings-views-0-query"]),
        (
            "settings-nav-connections",
            &["settings-connect-jira", "settings-connect-bitbucket", "settings-connect-github", "settings-connect-slack", "settings-connections-repos"],
        ),
        ("settings-nav-automation", &["settings-automation-on-start", "settings-automation-on-pr-opened", "settings-automation-add-deploy"]),
        ("settings-nav-editors", &["settings-editors-0-enabled", "settings-editors-0-app"]),
    ] {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            window.click(section, cx);
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in fields {
                window.find(*id);
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn branch_naming_saves_the_agent_that_names_new_branches(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-nav-branch", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-branch-pattern").label(), Some("feature/<KEY>,<KEY>-<title>"), "the demo names by title");
        assert!(window.try_find("settings-branch-generator-custom").is_none());
        window.click("settings-branch-generator-claude", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-branch-pattern").label(), Some("feature/<KEY>,<KEY>-<summary>"));
        window.click("settings-save", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["branch"]["generator"], json!(["claude", "-p", "--tools", "", "--strict-mcp-config"]));
}

#[gpui_kit::test]
fn repaint_and_navigation_reuse_validation_but_draft_edits_invalidate_it(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let count = || VALIDATIONS.with(Cell::get);
    let before = count();
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(count(), before + 1, "body and footer share the initial validation");
        for _ in 0..3 {
            window.render_frame(cx);
        }
        window.press("down", cx);
        window.render_frame(cx);
        window.find("settings-branch-prefix");
        assert_eq!(count(), before + 1, "repainting and navigating don't validate");
        window.click("settings-branch-prefix", cx);
        window.input("work/", cx);
    })
    .unwrap();
    // GPUI delivers InputEvent::Change when the input update ends.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(count(), before + 2, "typing invalidates the review");
        window.click("settings-nav-commit", cx);
        window.render_frame(cx);
        assert_eq!(count(), before + 2, "blur and navigation keep the review");
        window.click("settings-commit-push-after", cx);
        window.render_frame(cx);
        assert_eq!(count(), before + 3, "checkbox edits also invalidate the review");
    })
    .unwrap();
}

#[gpui_kit::test]
fn save_changes_only_the_requested_keys(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let mut before: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    before["desks"][0]["projects"][0]["deploys"] =
        json!([{"enabled":true,"repo":"shop","branch":"dev","channel":"C0123DEMO","contains":"finished","status":"리뷰 중"}]);
    std::fs::write(&path, serde_json::to_vec_pretty(&before).unwrap()).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        edit(window, cx, "settings-commit-template", "[saved] {keys}");
        window.click("settings-generator-claude", cx);
        window.click("settings-nav-automation", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        reveal_setting(window, cx, "settings-automation-deploys-0-enabled");
        window.click("settings-automation-deploys-0-enabled", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| window.click("settings-save", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| assert!(!window.has_active_dialog(cx))).unwrap();
    before["commit"]["template"] = json!("[saved] {keys}");
    before["commit"]["generator"] = json!(["claude", "-p", "--tools", "", "--strict-mcp-config"]);
    before["desks"][0]["projects"][0]["deploys"][0]["enabled"] = json!(false);
    let actual: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(actual, before);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(desk.read(cx).session.as_ref().unwrap().config.commit.template, "[saved] {keys}"));
}

fn demo_with_disconnected_desk(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, PathBuf, Config) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let mut config = Config::load(&path).unwrap();
    config.desks.push(Desk { name: "XYZ".into(), projects: vec![Project { key: "XYZ".into(), ..Project::default() }], ..Desk::default() });
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    (handle, desk, path, config)
}

#[gpui_kit::test]
fn saving_a_psr_edit_leaves_unvisited_gmn_disconnected(cx: &mut TestAppContext) {
    let (handle, desk, path, mut expected) = demo_with_disconnected_desk(cx);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings_for(Some("Shop".into()), Section::Connections, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Shop"));
        assert_clean_footer(window);
        window.click("settings-nav-views", cx);
        window.render_frame(cx);
        edit(window, cx, "settings-views-0-name", "ABC issues");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| window.click("settings-save", cx)).unwrap();
    cx.run_until_parked();
    expected.desk_mut("Shop").unwrap().views[0].name = "ABC issues".into();
    assert_eq!(Config::load(&path).unwrap(), expected);
}

#[gpui_kit::test]
fn jira_connect_rejects_wrong_token_then_saves_and_disconnects(cx: &mut TestAppContext) {
    use hj_desk_providers::{jira_token_name, secret};

    let (handle, desk, path, mut expected) = demo_with_disconnected_desk(cx);
    let tracker = Tracker::jira("xyz.atlassian.net", "demo@example.test");
    let token_name = jira_token_name(&tracker);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.runner.clone());
    // The demo normally starts with a fake token for every name. Clear this fixture's item.
    secret::remove(runner.as_ref(), &token_name).unwrap();
    assert!(secret::kept(runner.as_ref(), &token_name).is_none());
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings_for(Some("XYZ".into()), Section::Connections, window, cx));
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-connect-jira-status").label(), Some("Not connected"));
        window.click("settings-connect-jira-open", cx);
        window.render_frame(cx);
        edit(window, cx, "settings-connect-jira-host", "xyz.atlassian.net");
        edit(window, cx, "settings-connect-jira-email", "demo@example.test");
        reveal_setting(window, cx, "settings-connect-jira-token");
        edit(window, cx, "settings-connect-jira-token", "wrong");
        window.render_frame(cx);
        reveal_setting(window, cx, "settings-connect-jira-submit");
        window.click("settings-connect-jira-submit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(secret::kept(runner.as_ref(), &token_name).is_none());
    assert_eq!(Config::load(&path).unwrap(), expected);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let error = window.find("settings-connect-jira-message");
        let error = error.label().unwrap();
        assert!(error.contains("did not accept this email and token") && error.contains("401") && !error.contains("wrong"));
        assert_eq!(window.find("settings-connect-jira-host").value(), Some("xyz.atlassian.net"));
        assert_eq!(window.find("settings-connect-jira-email").value(), Some("demo@example.test"));
        let token = window.find("settings-connect-jira-token");
        assert_eq!(token.role(), Some(Role::PasswordInput));
        assert_ne!(token.value(), Some("wrong"));
        reveal_setting(window, cx, "settings-connect-jira-token");
        edit(window, cx, "settings-connect-jira-token", "good-demo-token");
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let desk = expected.desk_mut("XYZ").unwrap();
    desk.upsert_tracker("jira".into(), tracker);
    desk.views.push(desk.starter_view());
    desk.views.push(hj_desk_core::config::View {
        id: "watching".into(),
        name: "Watching".into(),
        tracker: "jira".into(),
        query: "project = XYZ AND watcher = currentUser() AND statusCategory != Done ORDER BY updated DESC".into(),
        group_by: hj_desk_core::ticket::GroupBy::Status,
    });
    assert_eq!(Config::load(&path).unwrap(), expected, "a first connection persists both starter views");
    assert!(secret::kept(runner.as_ref(), &token_name).is_some_and(|value| value == "good-demo-token"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-connect-jira-token").is_none());
        assert_eq!(window.find("settings-connect-jira-message").label(), Some("Connected as Demo User"));
        assert_eq!(window.find("settings-connect-jira-status").label(), Some("Connected · xyz.atlassian.net as demo@example.test"));
        reveal_setting(window, cx, "settings-connect-jira-open");
        window.click("settings-connect-jira-open", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-connect-jira-host").value(), Some("xyz.atlassian.net"));
        assert_eq!(window.find("settings-connect-jira-email").value(), Some("demo@example.test"));
        reveal_setting(window, cx, "settings-connect-jira-cancel");
        window.click("settings-connect-jira-cancel", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-connect-jira-token").is_none());
        // The expanded form scrolled the card's header out of view.
        window.scroll("settings-pane", ScrollDelta::Pixels(point(px(0.), px(3000.))), cx);
        window.render_frame(cx);
        assert_in_settings_pane(window, "settings-connect-jira-disconnect");
        let button = window.find("settings-connect-jira-disconnect");
        assert_ne!(button.disabled(), Some(true));
        assert!(button.bounds().right() <= window.find("settings-pane").bounds().right());
        window.click("settings-connect-jira-disconnect", cx);
        window.render_frame(cx);
        assert_eq!(Config::load(&path).unwrap(), expected, "opening the confirmation does not disconnect");
        reveal_setting(window, cx, "settings-connect-jira-disconnect-confirm");
        window.click("settings-connect-jira-disconnect-confirm", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-connect-jira-status").label(), Some("Not connected"));
        assert_clean_footer(window);
        window.click("settings-close", cx);
        assert!(!window.has_active_dialog(cx));
    })
    .unwrap();
    expected.desk_mut("XYZ").unwrap().remove_tracker("jira").unwrap();
    assert_eq!(Config::load(&path).unwrap(), expected);
    assert!(secret::kept(runner.as_ref(), &token_name).is_none());
}

#[test]
fn jira_connect_rolls_back_the_token_if_an_external_edit_wins_after_validation() {
    use hj_desk_core::run::{Cmd, Output, Runner};
    use hj_desk_providers::{jira_token_name, secret};
    use std::sync::Mutex;

    struct EditOnStore {
        runner: Arc<dyn Runner>,
        path: PathBuf,
        external: Mutex<Option<Config>>,
    }

    impl Runner for EditOnStore {
        fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            let result = self.runner.run(cmd)?;
            if cmd.program == "security"
                && cmd.args == ["-i"]
                && let Some(external) = self.external.lock().unwrap().take()
            {
                // The Jira sign-in has accepted the token and the demo keychain just stored it.
                external.save(&self.path)?;
            }
            Ok(result)
        }
    }

    let (before, mut backend) = crate::demo::build().unwrap();
    let path = backend.config_path.clone();
    let demo_runner = backend.runner.clone();
    let mut external = before.clone();
    external.commit.template.push_str(" (external edit)");
    let change = ConnectionChange::Connect {
        target: ConnectionTarget::default_for(Service::Jira),
        typed: Typed { host: "example.atlassian.net".into(), email: "demo@example.test".into(), token: "replacement-demo-token".into(), ..Typed::default() },
        repo: None,
    };
    let key = jira_token_name(before.desk("Shop").unwrap().tracker("jira").unwrap());
    for previous in [Some("original-demo-token"), None] {
        before.save(&path).unwrap();
        if let Some(token) = previous {
            secret::store(demo_runner.as_ref(), &key, token).unwrap();
        } else {
            secret::remove(demo_runner.as_ref(), &key).unwrap();
        }
        backend.runner = Arc::new(EditOnStore { runner: demo_runner.clone(), path: path.clone(), external: Mutex::new(Some(external.clone())) });
        let error = apply_connection_change(&path, &before, "Shop", &change, &backend).err().expect("the external edit must block the save");
        assert_eq!(error, DISK_CHANGED);
        assert!(secret::kept(demo_runner.as_ref(), &key).as_deref() == previous, "the old keychain entry must survive unchanged");
        assert_eq!(Config::load(&path).unwrap(), external);
    }
}

#[test]
fn jira_disconnect_keeps_the_token_if_settings_cannot_be_written() {
    use hj_desk_providers::{jira_token_name, secret};

    let (mut before, backend) = crate::demo::build().unwrap();
    // With a single user of this site, a successful disconnect would delete its token.
    before.desk_mut("Pay").unwrap().remove_tracker("jira").unwrap();
    let path = &backend.config_path;
    before.save(path).unwrap();
    let saved_file = std::fs::read(path).unwrap();
    let key = jira_token_name(before.desk("Shop").unwrap().tracker("jira").unwrap());
    secret::store(backend.runner.as_ref(), &key, "original-demo-token").unwrap();
    std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
    let error = apply_connection_change(path, &before, "Shop", &ConnectionChange::Disconnect(ConnectionTarget::default_for(Service::Jira)), &backend)
        .err()
        .expect("the settings writer must reject a directory at its temporary file path");
    assert!(!error.contains("original-demo-token"));
    assert!(secret::kept(backend.runner.as_ref(), &key).is_some_and(|value| value == "original-demo-token"));
    assert_eq!(std::fs::read(path).unwrap(), saved_file);
}

#[gpui_kit::test]
fn renaming_a_desk_in_settings_moves_its_bitbucket_account_and_token(cx: &mut TestAppContext) {
    use hj_desk_providers::{ATLASSIAN_EMAIL, BITBUCKET_API_TOKEN, scoped, secret};

    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let mut expected = Config::load(&path).unwrap();
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.runner.clone());
    let old_token = scoped(BITBUCKET_API_TOKEN, "Shop");
    let new_token = scoped(BITBUCKET_API_TOKEN, "Storefront");
    secret::store(runner.as_ref(), &old_token, "shop-demo-token").unwrap();
    secret::store(runner.as_ref(), &scoped(ATLASSIAN_EMAIL, "Shop"), "shop@example.test").unwrap();
    secret::remove(runner.as_ref(), &new_token).unwrap();
    secret::remove(runner.as_ref(), &scoped(ATLASSIAN_EMAIL, "Storefront")).unwrap();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings_for(Some("Shop".into()), Section::Connections, window, cx));
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-connect-bitbucket-status").label(), Some("Connected · shop@example.test"));
        window.click("settings-desk-rename", cx);
        window.render_frame(cx);
        edit(window, cx, "settings-desk-name", "Storefront");
        window.render_frame(cx);
        window.click("settings-desk-rename-submit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    expected.desk_mut("Shop").unwrap().name = "Storefront".into();
    assert_eq!(Config::load(&path).unwrap(), expected);
    assert!(secret::kept(runner.as_ref(), &old_token).is_none());
    assert!(secret::kept(runner.as_ref(), &new_token).is_some_and(|value| value == "shop-demo-token"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Storefront"));
        assert_eq!(window.find("settings-connect-bitbucket-status").label(), Some("Connected · shop@example.test"));
    })
    .unwrap();
}

fn recipes(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| window.click("settings-nav-automation", cx)).unwrap();
    (handle, desk)
}

const DEPLOY_SENTENCE: &str = "When a pull request merges into dev in shop and #C0DEMO says “deploy finished”, move its ABC tickets to dev 반영.";
const BLANK_SENTENCE: &str = "When a pull request merges into ‹branch› in any repo and #‹channel› says “‹text›”, move its ABC tickets to ‹status›.";
const SENTENCE: &str = "settings-automation-deploys-0-sentence";

#[gpui_kit::test]
fn recipe_sentences_describe_all_three_draft_rules(cx: &mut TestAppContext) {
    let (handle, _) = recipes(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-nav-connections", cx);
        window.render_frame(cx);
        assert!(window.try_find(SENTENCE).is_none());
        assert!(window.try_find("settings-automation-add-deploy").is_none());
        assert_eq!(window.find("settings-connect-slack").label(), Some("Slack"));
        assert_eq!(window.find("settings-desk").label(), Some("Desk"));
        assert_eq!(window.find("settings-all-desks").label(), Some("All desks"));
        assert_eq!(window.find("settings-desk-rename").label(), Some("Rename desk…"));
        window.click("settings-nav-automation", cx);
        window.render_frame(cx);
        assert_eq!(window.find(SENTENCE).label(), Some(DEPLOY_SENTENCE));
        assert_eq!(window.find("settings-automation-deploys-0-enabled").label(), Some("Deploy rule 1"));
        assert_eq!(window.find("settings-automation-on-start").value(), Some("진행 중"));
        assert_eq!(window.find("settings-automation-on-start-sentence").label(), Some("When I take a ABC ticket, move it to 진행 중."));
        assert_eq!(window.find("settings-automation-on-pr-opened-sentence").label(), Some("When I open a pull request, move its ABC tickets to 리뷰 중."));
        assert!(window.try_find("settings-automation-on-start-enabled").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn selecting_off_in_pay_saves_only_pay(cx: &mut TestAppContext) {
    let (handle, desk) = recipes(cx);
    let path = settings_file(cx, &desk);
    let mut expected = Config::load(&path).unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Shop"));
        window.within("settings-desk").click("input", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").expanded(), Some(true));
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Pay"));
        assert!(window.try_find(SENTENCE).is_none());
        assert_eq!(window.find("settings-automation-on-pr-opened-sentence").label(), Some("When I open a pull request, move its PAY tickets to QA."));
        window.within("settings-automation-on-pr-opened").click("input", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-automation-on-pr-opened").expanded(), Some(true));
        for _ in 0..3 {
            window.press("up", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-automation-on-pr-opened-sentence").label(), Some("When I open a pull request, PAY tickets do not move."));
        window.click("settings-save", cx);
    })
    .unwrap();
    cx.run_until_parked();
    expected.project_mut("PAY").unwrap().on_pr_opened = None;
    assert_eq!(Config::load(&path).unwrap(), expected);
}

#[gpui_kit::test]
fn automation_picker_limits_edits_to_the_selected_project_in_a_desk(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let mut expected = Config::load(&path).unwrap();
    let pay = expected.desk_mut("Pay").unwrap().projects.pop().unwrap();
    expected.desk_mut("Shop").unwrap().projects.push(pay);
    expected.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings(Section::Automation, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Shop"));
        assert_eq!(window.find("settings-automation-project").value(), Some("ABC"));
        window.within("settings-automation-project").click("input", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-automation-project").expanded(), Some(true));
        let mut picker = window.within("settings-automation-project");
        let pay = picker.find_all("settings-option").into_iter().find(|option| option.label() == Some("PAY")).expect("PAY option");
        picker.within(pay.path()[pay.path().len() - 2].clone()).click("settings-option", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Shop"));
        assert_eq!(window.find("settings-automation-project").value(), Some("PAY"));
        assert_eq!(window.find("settings-automation-on-pr-opened").value(), Some("QA"));
        window.within("settings-automation-on-pr-opened").click("input", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-automation-on-pr-opened").expanded(), Some(true));
        for _ in 0..3 {
            window.press("up", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-automation-on-pr-opened").value(), Some("Off"));
        window.click("settings-save", cx);
    })
    .unwrap();
    cx.run_until_parked();
    expected.project_mut("PAY").unwrap().on_pr_opened = None;
    assert_eq!(Config::load(&path).unwrap(), expected);
}

#[gpui_kit::test]
fn a_removed_status_blocks_save_and_focuses_its_project(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let mut config = Config::load(&path).unwrap();
    config.project_mut("ABC").unwrap().on_pr_opened = Some("코드 리뷰".into());
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings_for(Some("Pay".into()), Section::Automation, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Pay"));
        window.click("settings-nav-commit", cx);
        edit(window, cx, "settings-commit-template", "A draft blocked by the removed status");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-save", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Shop (invalid)"));
        let picker = window.find("settings-automation-on-pr-opened");
        assert_eq!(picker.value(), Some("코드 리뷰 (not in ABC)"));
        assert_eq!(picker.focused(), Some(true));
        assert_eq!(window.find("settings-automation-on-pr-opened-error").label(), Some("코드 리뷰 is not a status of ABC. Pick another."));
    })
    .unwrap();
    assert_eq!(Config::load(&path).unwrap(), config);
}

fn demo_without_background_refresh(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update(|cx| {
        desk.update(cx, |desk, _| {
            // Avoid replacing the injected snapshots during these tests.
            desk.config_watch = None;
            desk.deploy_timer = None;
            desk._refresh_task = Task::ready(());
            desk.refresh_queue = Default::default();
        })
    });
    (handle, desk)
}

#[gpui_kit::test]
fn connections_reports_the_project_workflow_error_separately_from_sign_in(cx: &mut TestAppContext) {
    let (handle, desk) = demo_without_background_refresh(cx);
    const REASON: &str = "example.atlassian.net has no project ABC, or this account cannot see it";
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).status_problems.insert("ABC".into(), REASON.into());
            desk.open_settings(Section::Connections, window, cx);
        });
        window.render_frame(cx);
        assert_eq!(window.find("settings-connections-tracker-status").label(), Some(REASON));
        assert_eq!(window.find("settings-connections-tracker-retry").label(), Some("Retry"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn statuses_load_and_retry_without_changing_the_draft(cx: &mut TestAppContext) {
    let (handle, desk) = demo_without_background_refresh(cx);
    let path = settings_file(cx, &desk);
    let before = std::fs::read(&path).unwrap();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).statuses.remove("ABC");
            desk.open_settings(Section::Automation, window, cx);
        });
        window.render_frame(cx);
        let picker = window.find("settings-automation-on-start");
        assert_eq!(picker.value(), Some("진행 중"));
        assert_eq!(picker.disabled(), Some(true));
        assert_clean_footer(window);
    })
    .unwrap();
    cx.update(|cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).status_problems.insert("ABC".into(), "403".into());
            cx.notify();
        });
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("settings-automation-statuses-problem");
        let field = window.find("settings-automation-on-start");
        assert_eq!(field.label(), Some("Status name"));
        assert_eq!(field.value(), Some("진행 중"));
        window.click("settings-automation-statuses-retry", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-automation-statuses-problem").is_none());
        assert_eq!(window.find("settings-automation-on-start").value(), Some("진행 중"));
        assert_clean_footer(window);
    })
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[gpui_kit::test]
fn connections_membership_saves_the_tabs_a_repository_is_checked_in(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings(Section::Connections, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let path = settings_file(cx, &desk);
    let mut expected = Config::load(&path).unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-connect-jira-status").label(), Some("Connected · example.atlassian.net as demo@example.test"));
        assert_eq!(window.find("settings-connect-github-hint").label(), Some(Service::Github.needs()));
        assert!(window.try_find("settings-connect-github-disconnect").is_none());
        assert_eq!(window.find("settings-connections-repo-shop").checked(), Some(true));
        assert_eq!(window.find("settings-connections-repo-pay").checked(), Some(false));
        reveal_setting(window, cx, "settings-connections-repo-pay");
        window.click("settings-connections-repo-pay", cx);
        window.click("settings-connections-repo-shop", cx);
        window.click("settings-save", cx);
    })
    .unwrap();
    cx.run_until_parked();
    // Unchecking the last tab of a repository hides it; its projects stay as they were.
    expected.desks[0].repos = vec!["pay".into()];
    assert_eq!(Config::load(&path).unwrap(), expected);
}

#[gpui_kit::test]
fn recipe_sentence_shows_any_repo_for_an_unscoped_rule(cx: &mut TestAppContext) {
    let (handle, _) = recipes(cx);
    cx.update_window(handle, |_, window, cx| {
        reveal_setting(window, cx, "settings-automation-deploys-0-Any");
        window.click("settings-automation-deploys-0-Any", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(SENTENCE).label(),
            Some("When a pull request merges into dev in any repo and #C0DEMO says “deploy finished”, move its ABC tickets to dev 반영.")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn recipe_sentence_shows_a_branch_gap_and_invalid_draft_cannot_save(cx: &mut TestAppContext) {
    let (handle, desk) = recipes(cx);
    let path = settings_file(cx, &desk);
    let before = std::fs::read(&path).unwrap();
    cx.update_window(handle, |_, window, cx| {
        reveal_setting(window, cx, "settings-automation-deploys-0-branch");
        edit(window, cx, "settings-automation-deploys-0-branch", "");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(SENTENCE).label(),
            Some("When a pull request merges into ‹branch› in shop and #C0DEMO says “deploy finished”, move its ABC tickets to dev 반영.")
        );
        window.click("settings-save", cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("settings-automation-deploys-0-branch-error").label(), Some("Enter the branch pull requests are merged into"));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[gpui_kit::test]
fn recipe_sentence_for_a_new_deploy_rule_shows_all_four_gaps(cx: &mut TestAppContext) {
    let (handle, _) = recipes(cx);
    cx.update_window(handle, |_, window, cx| {
        reveal_setting(window, cx, "settings-automation-deploys-0-remove");
        window.click("settings-automation-deploys-0-remove", cx);
        assert!(window.try_find(SENTENCE).is_none());
        reveal_setting(window, cx, "settings-automation-add-deploy");
        window.click("settings-automation-add-deploy", cx);
        window.render_frame(cx);
        assert_eq!(window.find(SENTENCE).label(), Some(BLANK_SENTENCE));
    })
    .unwrap();
}

#[test]
fn recipe_formatters_match_templates_and_normalize_display_only() {
    assert_eq!(deploy_sentence(true, "ABC", Some(" shop "), " dev ", " #C0DEMO ", " deploy finished ", " dev 반영 "), DEPLOY_SENTENCE);
    assert_eq!(deploy_sentence(true, "ABC", None, " \t", " # ", " ", " \t"), BLANK_SENTENCE);
    assert_eq!(
        deploy_sentence(false, "ABC", Some("removed"), "dev", "C0DEMO", "deploy finished", ""),
        "Off — when a pull request merges into dev in removed and #C0DEMO says “deploy finished”, move its ABC tickets to ‹status›."
    );
    assert_eq!(
        deploy_sentence(true, "ABC", Some("shop"), "", "C0DEMO", "deploy finished", "dev 반영"),
        "When a pull request merges into ‹branch› in shop and #C0DEMO says “deploy finished”, move its ABC tickets to dev 반영."
    );
    assert_eq!(
        deploy_sentence(true, "ABC", Some("shop"), "dev", "", "deploy finished", "dev 반영"),
        "When a pull request merges into dev in shop and #‹channel› says “deploy finished”, move its ABC tickets to dev 반영."
    );
    assert_eq!(
        deploy_sentence(true, "ABC", Some("shop"), "dev", "C0DEMO", "", "dev 반영"),
        "When a pull request merges into dev in shop and #C0DEMO says “‹text›”, move its ABC tickets to dev 반영."
    );
    assert_eq!(status_sentence("ABC", true, Some("진행 중")), "When I take a ABC ticket, move it to 진행 중.");
    assert_eq!(status_sentence("ABC", true, None), "When I take a ABC ticket, nothing moves.");
    assert_eq!(status_sentence("PAY", false, Some("QA")), "When I open a pull request, move its PAY tickets to QA.");
    assert_eq!(status_sentence("PAY", false, None), "When I open a pull request, PAY tickets do not move.");
}

#[gpui_kit::test]
fn slack_connection_and_automation_poll_interval_are_separate(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let before = std::fs::read(&path).unwrap();
    const FIELD: &str = "settings-automation-poll-seconds";
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        desk.update(cx, |desk, cx| desk.open_desk_connections("Shop", ConnectionFocus::Slack, window, cx));
        window.render_frame(cx);
        assert!(window.try_find(FIELD).is_none());
        assert!(window.try_find("settings-connect-slack-open").is_some());
        reveal_setting(window, cx, "settings-connect-slack-open");
        window.click("settings-connect-slack-open", cx);
        window.render_frame(cx);
        let hint = window.find("settings-connect-slack-hint");
        let hint = hint.label().unwrap();
        assert!(hint.contains("User Token (xoxp-) for Summary mentions and DMs"));
        assert!(hint.contains("Bot Token (xoxb-)"));
        window.click("settings-nav-automation", cx);
        window.render_frame(cx);
        assert_eq!(window.find(FIELD).value(), Some("60"));
        reveal_setting(window, cx, FIELD);
        edit(window, cx, FIELD, "9");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-save", cx);
        window.find("settings-automation-poll-seconds-error");
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    cx.update_window(handle, |_, window, cx| {
        reveal_setting(window, cx, FIELD);
        edit(window, cx, FIELD, "10");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| window.click("settings-save", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(Config::load(&path).unwrap().poll_seconds, 10);
}

fn render_revealed_focus(window: &mut Window, cx: &mut App) {
    window.render_frame(cx);
    window.simulate_next_frame(cx);
    window.render_frame(cx);
}

fn assert_in_settings_pane(window: &Window, id: &'static str) {
    let pane = window.find("settings-pane").bounds();
    let control = window.find(id);
    let bounds = control.bounds();
    assert!(control.visible() && bounds.top() >= pane.top() && bounds.bottom() <= pane.bottom(), "{id} {bounds:?} outside the pane {pane:?}");
}

#[gpui_kit::test]
fn tabbing_automation_reveals_the_deploy_inputs(cx: &mut TestAppContext) {
    let (handle, _) = recipes(cx);
    cx.simulate_window_resize(handle, size(px(1500.), px(600.)));
    const CONTROLS: [&str; 9] = [
        "settings-automation-deploys-0-enabled",
        "settings-automation-deploys-0-remove",
        "settings-automation-deploys-0-Any",
        "settings-automation-deploys-0-shop",
        "settings-automation-deploys-0-branch",
        "settings-automation-deploys-0-channel",
        "settings-automation-deploys-0-contains",
        "settings-automation-deploys-0-status",
        "settings-automation-add-deploy",
    ];
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.find("settings-automation-add-deploy").visible());
    })
    .unwrap();
    let mut seen = Vec::new();
    // Walk through the workflow controls before the deploy inputs.
    for _ in 0..30 {
        cx.update_window(handle, |_, window, cx| {
            window.press("tab", cx);
            render_revealed_focus(window, cx);
            if let Some(id) = CONTROLS.into_iter().find(|id| window.find(*id).focused() == Some(true)) {
                assert_in_settings_pane(window, id);
                seen.push(id);
            }
        })
        .unwrap();
        if seen.last() == Some(&"settings-automation-add-deploy") {
            break;
        }
    }
    assert_eq!(seen, CONTROLS);
}

#[gpui_kit::test]
fn accessibility_press_adds_one_deploy_rule_without_revealing_the_button_first(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(DeployPressProbe::default()));
    let (handle, _) = recipes(cx);
    cx.simulate_window_resize(handle, size(px(1500.), px(600.)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let add = window.find("settings-automation-add-deploy");
        assert!(!add.visible());
        assert_ne!(add.focused(), Some(true));
        assert_eq!(window.find("settings-automation-deploys-0-remove").label(), Some("Remove deploy rule 1"));
        assert!(window.try_find("settings-automation-deploys-1-remove").is_none());

        let press = cx.global::<DeployPressProbe>().0.borrow().clone().unwrap();
        press(window, cx);
        render_revealed_focus(window, cx);

        assert_eq!(window.find("settings-automation-deploys-1-remove").label(), Some("Remove deploy rule 2"));
        assert!(window.try_find("settings-automation-deploys-2-remove").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn save_reveals_the_invalid_message_after_scrolling_away(cx: &mut TestAppContext) {
    let (handle, desk) = recipes(cx);
    cx.simulate_window_resize(handle, size(px(1500.), px(600.)));
    let path = settings_file(cx, &desk);
    let before = std::fs::read(&path).unwrap();
    const FIELD: &str = "settings-automation-deploys-0-contains";
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        reveal_setting(window, cx, FIELD);
        edit(window, cx, FIELD, "");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        render_revealed_focus(window, cx);
        window.scroll("settings-pane", ScrollDelta::Pixels(point(px(0.), px(1000.))), cx);
        assert!(!window.find(FIELD).visible());
        window.click("settings-save", cx);
        render_revealed_focus(window, cx);
        assert_eq!(window.find(FIELD).focused(), Some(true));
        assert_in_settings_pane(window, FIELD);
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[gpui_kit::test]
fn status_popup_exposes_each_option_by_its_title(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_settings(Section::Automation, window, cx));
        window.render_frame(cx);
        window.within("settings-automation-on-start").click("input", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let options = window.find_all("settings-option");
        let labels = options.iter().filter(|option| option.visible()).map(|option| option.label().unwrap()).collect::<Vec<_>>();
        assert_eq!(labels, ["Off", "할 일", "진행 중", "리뷰 중", "dev 반영", "완료"]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn connections_grows_with_the_window_without_clipping_the_footer(cx: &mut TestAppContext) {
    let (handle, _) = recipes(cx);
    let mut height = px(0.);
    for viewport in [600., 1084.] {
        cx.simulate_window_resize(handle, size(px(1500.), px(viewport)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let pane = window.find("settings-pane").bounds();
            assert!(pane.size.height > height);
            height = pane.size.height;
            let close = window.find("settings-close");
            assert!(
                close.visible() && pane.bottom() <= close.bounds().top() && close.bounds().bottom() <= px(viewport),
                "pane={pane:?}, close={:?}, visible={}, viewport={viewport}",
                close.bounds(),
                close.visible()
            );
        })
        .unwrap();
    }
    assert!(height > px(440.));
}

#[gpui_kit::test]
fn invalid_separator_blocks_save_and_moves_focus_to_the_field(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let before = std::fs::read(&path).unwrap();
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-nav-branch", cx);
        edit(window, cx, "settings-branch-separator", "");
        window.click("settings-nav-commit", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| window.click("settings-save", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("settings-nav-branch").label(), Some("Branch naming (invalid)"));
        window.find("settings-branch-separator-error");
        window.input("+", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-branch-separator").value(), Some("+"), "save focused the invalid field");
        assert!(window.try_find("settings-branch-separator-error").is_none());
    })
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[gpui_kit::test]
fn external_edit_updates_a_clean_draft_and_offers_reload_when_dirty(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    open(cx, handle);
    let mut config = Config::load(&path).unwrap();
    config.commit.template = "External edit 1".into();
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-commit-template").value(), Some("External edit 1"));
        assert!(window.try_find("settings-reload").is_none());
        edit(window, cx, "settings-commit-template", "Local draft");
    })
    .unwrap();
    config.commit.template = "External edit 2".into();
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-commit-template").value(), Some("Local draft"));
        window.click("settings-reload", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-commit-template").value(), Some("External edit 2"));
        assert!(window.try_find("settings-reload").is_none());
    })
    .unwrap();
    assert_eq!(Config::load(&path).unwrap().commit.template, "External edit 2");
}

#[gpui_kit::test]
fn toolbar_opens_settings_and_a_second_open_keeps_the_same_dialog(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("desk-settings", cx);
        window.find("settings-commit-template");
        window.click("settings-nav-branch", cx);
        desk.update(cx, |desk, cx| desk.open_settings(Section::Commit, window, cx));
        window.render_frame(cx);
        window.find("settings-branch-prefix");
        window.click("settings-close", cx);
        assert!(!window.has_active_dialog(cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn escape_closes_clean_settings(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.press("escape", cx);
        assert!(!window.has_active_dialog(cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cmd_enter_saves_the_settings_draft(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_clean_footer(window);
        edit(window, cx, "settings-commit-template", "Saved with the keyboard");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-close").is_none());
        assert_eq!(window.find("settings-cancel").label(), Some("Cancel"));
        assert_eq!(window.find("settings-save").label(), Some("Save"));
        window.press("cmd-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| assert!(!window.has_active_dialog(cx))).unwrap();
    assert_eq!(Config::load(&path).unwrap().commit.template, "Saved with the keyboard");
}

#[gpui_kit::test]
fn the_last_checked_editor_cannot_be_disabled(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-nav-editors", cx);
        window.click("settings-editors-1-enabled", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-editors-0-enabled").disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn disabled_deploy_rules_still_show_the_field_error_and_cannot_save(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let mut config = Config::load(&path).unwrap();
    config.desks[0].projects[0].deploys.clear();
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let before = std::fs::read(&path).unwrap();
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-nav-automation", cx);
        window.render_frame(cx);
        reveal_setting(window, cx, "settings-automation-add-deploy");
        window.click("settings-automation-add-deploy", cx);
        reveal_setting(window, cx, "settings-automation-deploys-0-enabled");
        window.click("settings-automation-deploys-0-enabled", cx);
        window.click("settings-save", cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("settings-nav-automation").label(), Some("Automation (invalid)"));
        assert_ne!(window.find("settings-automation-deploys-0-channel").disabled(), Some(true));
        assert_eq!(
            window.find("settings-automation-deploys-0-channel-error").label(),
            Some("Use the channel ID, not its name. In Slack: channel details, at the bottom.")
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[gpui_kit::test]
fn server_url_without_a_command_shows_the_field_error_and_cannot_save(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let before = std::fs::read(&path).unwrap();
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-nav-repos", cx);
        edit(window, cx, "settings-repos-0-server-command", "");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-save", cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("settings-repos-0-server-command-error").label(), Some("Enter the command that starts the server"));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[gpui_kit::test]
fn save_rejects_an_unseen_file_change_then_allows_an_acknowledged_overwrite(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| edit(window, cx, "settings-commit-template", "Local draft")).unwrap();
    let mut external = Config::load(&path).unwrap();
    external.commit.template = "External edit before the tick".into();
    external.save(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    cx.update_window(handle, |_, window, cx| window.click("settings-save", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("settings-disk-changed").label(), Some(DISK_CHANGED));
        assert!(window.try_find("settings-reload").is_none());
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("settings-reload");
        window.click("settings-save", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(Config::load(&path).unwrap().commit.template, "Local draft");
    cx.update_window(handle, |_, window, cx| assert!(!window.has_active_dialog(cx))).unwrap();
}

#[gpui_kit::test]
fn new_view_ids_are_numbered_without_renaming_saved_ids(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-nav-views", cx);
        assert_eq!(window.find("settings-views-0-up").label(), Some("Move Mine (mine) up"));
        assert_eq!(window.find("settings-views-0-down").label(), Some("Move Mine (mine) down"));
        assert_eq!(window.find("settings-views-0-remove").label(), Some("Remove Mine (mine)"));
        edit(window, cx, "settings-views-0-name", "Renamed Mine");
        window.click("settings-views-add", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-views-2").label(), Some("Unnamed view (draft 3)"));
        edit(window, cx, "settings-views-2-name", "내 업무");
        edit(window, cx, "settings-views-2-query", "status = Open");
        window.click("settings-views-add", cx);
        edit(window, cx, "settings-views-3-name", "담당 작업");
        edit(window, cx, "settings-views-3-query", "status = Open");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| window.click("settings-save", cx)).unwrap();
    cx.run_until_parked();
    let saved = Config::load(&path).unwrap();
    assert_eq!(saved.desks[0].views.iter().map(|view| view.id.as_str()).collect::<Vec<_>>(), ["mine", "sprint", "view", "view-2"]);
    assert_eq!(saved.desks[0].views[0].name, "Renamed Mine");
}

#[gpui_kit::test]
fn branch_previews_use_current_draft_and_cancel_preserves_the_file(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = settings_file(cx, &desk);
    let before = std::fs::read(&path).unwrap();
    open(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-nav-branch", cx);
        edit(window, cx, "settings-branch-prefix", "work/");
        edit(window, cx, "settings-branch-separator", "+");
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.press("enter", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "plain Enter and dirty Escape do not close settings");
        assert_eq!(window.find("settings-branch-preview-one").label(), Some("work/ABC-12-password-reset-mail"));
        assert_eq!(window.find("settings-branch-preview-two").label(), Some("work/ABC-12+ABC-15-password-reset-mail"));
        window.click("settings-cancel", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| assert!(!window.has_active_dialog(cx))).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), before);
}
