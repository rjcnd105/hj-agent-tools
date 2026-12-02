use super::{AgentState, Arc, Backend, Content, HjDesk, OnDone, Selection, SelectionKind, Snapshot, reading_text, section_label};
use crate::desk::{DeskButtonLabel as _, ROW_META_FONT, UI_FONT};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    tag::Tag,
    v_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    Styled, Subscription, Task, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use hj_desk_core::{
    action::{Answers, Target},
    herdr::{self, Terminal},
};

const TAIL_LINES: usize = 20;
const SCREEN_CHANGED: &str = "The terminal changed. Check it and send again.";

#[derive(Default)]
pub(super) struct AgentPane {
    pub(super) requested: Option<ReadStamp>,
    reply: Option<Reply>,
}

struct Reply {
    input: Entity<InputState>,
    check: Option<Task<()>>,
    note: Option<&'static str>,
    _subscription: Subscription,
}

#[derive(PartialEq, Eq)]
pub(super) enum ReadStamp {
    Missing,
    Live { status: String, turn: Option<u64> },
}

pub(super) fn address(selection: &Selection) -> Option<&str> {
    match selection {
        Selection::InRepo { kind: SelectionKind::Agent, name, .. } => Some(name),
        _ => None,
    }
}

pub(super) fn terminal<'a>(terminals: &'a [Terminal], address: &str) -> Option<&'a Terminal> {
    terminals.iter().find(|terminal| terminal.address == address && terminal.state == "live" && terminal.is_agent())
}

pub(super) fn display_title<'a>(terminal: Option<&'a Terminal>, address: &'a str) -> &'a str {
    terminal.and_then(|terminal| terminal.name.as_deref()).filter(|name| !name.trim().is_empty()).unwrap_or(address)
}

pub(super) fn stamp(terminals: &[Terminal], address: &str) -> ReadStamp {
    match terminal(terminals, address) {
        Some(agent) => ReadStamp::Live { status: agent.status.clone().unwrap_or_default(), turn: agent.turn },
        None => ReadStamp::Missing,
    }
}

pub(super) fn load(backend: &Backend, snapshot: &Snapshot, address: &str) -> Option<Arc<[String]>> {
    terminal(&snapshot.terminals, address).and_then(|_| read(backend, address))
}

fn read(backend: &Backend, address: &str) -> Option<Arc<[String]>> {
    // Screen contents and command errors stay out of Activity and the Snapshot.
    herdr::terminal_tail(backend.runner.as_ref(), address, TAIL_LINES).ok().map(Into::into)
}

impl HjDesk {
    pub(in crate::desk) fn selected_agent_detail_changed(&self, next: &[Terminal]) -> bool {
        self.ui.selected.as_ref().and_then(address).is_some_and(|addr| stamp(&self.snapshot.terminals, addr) != stamp(next, addr))
    }

    pub(super) fn sync_agent_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.agent.reply.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Reply in one line"));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { secondary: false, .. } => this.submit_agent_reply(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        self.detail.agent.reply = Some(Reply { input, check: None, note: None, _subscription: subscription });
    }

    fn current_agent_screen(&self, addr: &str) -> bool {
        self.detail.agent.requested.as_ref() == Some(&stamp(&self.snapshot.terminals, addr))
            && !self.detail.flights.iter().any(|(selection, _)| address(selection) == Some(addr))
    }

    fn submit_agent_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(addr) = self.detail.selection.as_ref().and_then(address).map(str::to_owned).filter(|addr| self.current_agent_screen(addr)) else { return };
        let Some(agent) = terminal(&self.snapshot.terminals, &addr).filter(|agent| matches!(agent.status.as_deref(), Some("blocked" | "done"))) else { return };
        let Some(session) = &self.session else { return };
        let Some(Ok(Content::Agent(Some(previous)))) = &self.detail.content else { return };
        let Some(form) = &mut self.detail.agent.reply else { return };
        let id = format!("agent.reply:{addr}");
        let target = Target::Agent { terminal: agent.clone() };
        let text = form.input.read(cx).value();
        if previous.is_empty() || form.check.is_some() || self.menus.is_running(&target, &id) || text.trim().is_empty() || text.contains(['\r', '\n']) {
            return;
        }
        let version = stamp(&self.snapshot.terminals, &addr);
        let revision = self.detail.revision;
        let (backend, before, input) = (session.backend.clone(), previous.clone(), form.input.clone());
        form.note = None;
        form.check = Some(cx.spawn_in(window, async move |desk, cx| {
            let probe = addr.clone();
            let fresh = cx.background_spawn(async move { read(&backend, &probe) }).await;
            let _ = desk.update_in(cx, |this, window, cx| {
                if this.detail.revision != revision {
                    return;
                }
                let Some(form) = this.detail.agent.reply.as_mut().filter(|form| form.input == input) else { return };
                form.check = None;
                cx.notify();
                if stamp(&this.snapshot.terminals, &addr) != version {
                    form.note = Some(SCREEN_CHANGED);
                    return;
                }
                match fresh {
                    Some(fresh) if fresh != before => {
                        this.detail.content = Some(Ok(Content::Agent(Some(fresh))));
                        form.note = Some(SCREEN_CHANGED);
                        return;
                    }
                    None => {
                        form.note = Some("Could not read the terminal. Try again.");
                        return;
                    }
                    _ => {}
                }
                if input.read(cx).value() != text {
                    return;
                }
                let answers = Answers::from([("text".into(), text.trim().to_owned())]);
                let done: OnDone = Box::new(move |this, report, window, cx| {
                    if report.failed.is_none() && this.detail.agent.reply.as_ref().is_some_and(|form| form.input == input) && input.read(cx).value() == text {
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                });
                this.invoke_with(target, &id, answers, Some(done), window, cx);
            });
        }));
        cx.notify();
    }

    pub(super) fn render_agent(&self, tail: Option<&Arc<[String]>>, cx: &Context<Self>) -> AnyElement {
        let Some(addr) = self.detail.selection.as_ref().and_then(address) else { return super::hint("Agent unavailable", cx) };
        let terminal = terminal(&self.snapshot.terminals, addr);
        let target = terminal.cloned().map(|terminal| Target::Agent { terminal });
        let state = AgentState::most_urgent(terminal);
        let (tag, label) = match state {
            Some(AgentState::Blocked) => (Tag::warning(), "Blocked"),
            Some(AgentState::Done) => (Tag::success(), "Done"),
            Some(AgentState::Working) => (Tag::info(), "Working"),
            Some(AgentState::Idle) => (Tag::secondary(), "Idle"),
            Some(AgentState::Live) => (Tag::secondary(), "Live"),
            None => (Tag::secondary(), "Unavailable"),
        };
        let (mono, muted) = (cx.theme().mono_font_family.clone(), cx.theme().muted_foreground);
        let focus = format!("agent.focus:{addr}");
        let reply = format!("agent.reply:{addr}");
        let sending = target.as_ref().is_some_and(|target| self.menus.is_running(target, &reply));
        let reply_status = matches!(state, Some(AgentState::Blocked | AgentState::Done));
        let can_reply = reply_status && tail.is_some_and(|lines| !lines.is_empty()) && self.current_agent_screen(addr);
        let header = h_flex()
            .gap_2()
            .child(super::compact_tag(tag).child(reading_text("detail-agent-status", label)))
            .when(display_title(terminal, addr) != addr, |header| {
                header.child(
                    reading_text("detail-agent-address", addr.to_owned())
                        .min_w_0()
                        .truncate()
                        .text_size(ROW_META_FONT)
                        .text_color(muted)
                        .font_family(mono.clone()),
                )
            })
            .child(div().flex_1())
            .child(Button::new("detail-agent-go").small().outline().desk_label("Go to agent").disabled(target.is_none()).on_click(cx.listener(
                move |this, _, window, cx| {
                    if let Some(target) = &target {
                        this.invoke(target.clone(), &focus, window, cx);
                    }
                },
            )));
        let lines = v_flex()
            .id("detail-agent-tail")
            .test_support()
            .p_2()
            .rounded(cx.theme().radius)
            .bg(cx.theme().secondary)
            .text_size(ROW_META_FONT)
            .font_family(mono)
            .line_height(px(16.));
        let lines = match tail {
            Some(lines_to_show) if !lines_to_show.is_empty() => lines.children(
                lines_to_show.iter().enumerate().map(|(ix, line)| reading_text(("detail-agent-line", ix), line.clone()).w_full().min_w_0().truncate()),
            ),
            Some(_) => lines.child(reading_text("detail-agent-tail-empty", "No terminal output yet").text_color(muted)),
            None => lines.child(reading_text("detail-agent-tail-empty", "Terminal output unavailable").text_color(muted)),
        };
        let tail_heading =
            h_flex().justify_between().child(section_label("Terminal output", cx)).when_some(tail.filter(|lines| !lines.is_empty()).cloned(), |row, lines| {
                row.child(
                    Button::new("detail-agent-copy")
                        .small()
                        .ghost()
                        .icon(IconName::Copy)
                        .tooltip("Copy terminal output")
                        .accessibility_label("Copy terminal output")
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")))),
                )
            });
        div()
            .id("detail-agent-scroll")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .child(v_flex().w_full().min_w_0().p_3().gap_4().child(header).child(v_flex().gap_1().child(tail_heading).child(lines)).when_some(
                self.detail.agent.reply.as_ref(),
                |pane, form| {
                    let checking = form.check.is_some();
                    let empty = form.input.read(cx).value().trim().is_empty();
                    let note = form.note.or((!can_reply).then_some(if reply_status {
                        "Read the question in Herdr before replying."
                    } else {
                        "You can reply when the agent is blocked or done."
                    }));
                    pane.child(
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("detail-agent-reply")
                                            .test_support()
                                            .flex_1()
                                            .min_w_0()
                                            .child(Input::new(&form.input).small().text_size(UI_FONT).aria_label("Reply in one line").disabled(!can_reply)),
                                    )
                                    .child(
                                        Button::new("detail-agent-reply-send")
                                            .small()
                                            .primary()
                                            .desk_label("Send")
                                            .disabled(!can_reply || empty || checking || sending)
                                            .loading(checking || sending)
                                            .on_click(cx.listener(|this, _, window, cx| this.submit_agent_reply(window, cx))),
                                    ),
                            )
                            .when_some(note, |form, note| form.child(reading_text("detail-agent-reply-note", note).text_size(ROW_META_FONT).text_color(muted))),
                    )
                },
            ))
            .into_any_element()
    }
}
