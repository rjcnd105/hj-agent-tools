use super::*;
use hj_desk_core::forge::ReviewState;

impl HjDesk {
    pub(super) fn render_pull_request(&self, view: &Arc<PrView>, cx: &Context<Self>) -> AnyElement {
        let owner = cx.entity().downgrade();
        let document = body::Document::new(owner.clone(), &self.detail.images);
        let view = view.clone();
        let now = self.snapshot_time();
        let highlighted = self.detail.highlighted_comment_id.clone();
        let loading = self.detail.pr_comment_task.is_some()
            && self.detail.selection == self.ui.selected
            && matches!(self.detail.pending_comment, Some(CommentTarget::Pr { .. }));
        let scroll = &self.detail.thread_scroll;
        let repo = self.detail.selection.as_ref().and_then(Selection::repo).unwrap_or_default().to_owned();
        let thread = list(scroll.clone(), move |ix, _, cx| {
            if ix == 0 {
                let Some(desk) = owner.upgrade() else { return div().into_any_element() };
                let status = match &view.comments {
                    None => Some("Loading comments…"),
                    Some(Err(_)) => Some("Could not load comments"),
                    Some(Ok(comments)) if comments.is_empty() && !loading => Some("No comments"),
                    _ => None,
                };
                return desk.read(cx).render_pull_request_header(&view.pr, status, &owner, cx);
            }
            let comment = &view.comments()[ix - 1];
            let highlighted = highlighted.as_deref() == Some(comment.id.as_str());
            let age = time::epoch_seconds(&comment.created).map_or_else(|| comment.created.clone(), |created| model::ago(now, created));
            let row = CommentRow::Pr { repo: repo.clone(), pr_id: view.pr.id, id: comment.id.clone() };
            let menu_owner = owner.clone();
            let action = comment_herdr::row_button(owner.clone(), row.clone());
            div()
                .w_full()
                .px_3()
                .pb_2()
                .child(
                    comment_row(format!("detail-pr-comment-{}", comment.id), highlighted, cx)
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_2()
                                .text_size(ROW_META_FONT)
                                .child(
                                    reading_text("detail-pr-comment-author", comment.author.clone())
                                        .font_semibold()
                                        .min_w_0()
                                        .truncate()
                                        .text_ellipsis_middle(),
                                )
                                .child(reading_text("detail-pr-comment-time", age).flex_shrink_0().text_color(cx.theme().muted_foreground))
                                .when(highlighted, |header| header.child(comment_highlight(cx)))
                                .child(div().flex_1())
                                .child(action),
                        )
                        .when_some(comment.location.as_ref(), |row, location| {
                            row.child(
                                h_flex().w_full().min_w_0().child(
                                    compact_tag(Tag::secondary().outline()).min_w_0().max_w_full().child(
                                        reading_text("detail-pr-comment-location", location.clone())
                                            .min_w_0()
                                            .truncate()
                                            .text_ellipsis_middle()
                                            .text_size(ROW_META_FONT)
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .tooltip({
                                                let location = location.clone();
                                                move |window, cx| Tooltip::new(location.clone()).build(window, cx)
                                            }),
                                    ),
                                ),
                            )
                        })
                        .child(document.draw("detail-pr-comment-body", &TicketBody::from(comment.body.as_str()), None, cx))
                        .context_menu(move |popup, _, _| comment_herdr::row_menu(popup, menu_owner.clone(), row.clone())),
                )
                .into_any_element()
        })
        .size_full();
        let viewport = Self::comment_viewport(div(), "detail-pr-scroll", scroll, &self.detail.focus, cx);
        v_flex()
            .size_full()
            .min_h_0()
            .child(viewport.child(thread).child(Scrollbar::vertical(scroll)))
            .when(loading, |pane| {
                pane.child(
                    reading_text("detail-pr-selected-comment-status", "Loading the selected comment…")
                        .px_3()
                        .py_1()
                        .text_size(UI_FONT)
                        .text_color(cx.theme().muted_foreground),
                )
            })
            .into_any_element()
    }

    fn render_pull_request_header(&self, pr: &PullRequest, comment_status: Option<&'static str>, owner: &WeakEntity<Self>, cx: &App) -> AnyElement {
        let repo = self.detail.selection.as_ref().and_then(Selection::repo).expect("a pull request has a repository");
        let item = self.snapshot.item(repo, &pr.source);
        let (tag, state) = match pr.state {
            PrState::Open => (Tag::info(), "Open"),
            PrState::Draft => (Tag::secondary().outline(), "Draft"),
            PrState::Merged => (Tag::success(), "Merged"),
            PrState::Declined => (Tag::danger().outline(), "Declined"),
        };
        let target = Target::PullRequest { repo: repo.to_owned(), pr: pr.clone() };
        let session = self.session.as_ref();
        let problem = session.map_or(Some("No Forge connected"), |session| session.backend.forge_write_problem(repo)).or_else(|| action::pr_closed_problem(pr));
        let action_button = |button_id: &'static str, label: &'static str, id: &'static str| {
            let running = self.menus.is_running(&target, id);
            let target = target.clone();
            Button::new(button_id)
                .accessibility_id(button_id)
                .small()
                .outline()
                .desk_label(label)
                .disabled(problem.is_some())
                .loading(running)
                .when_some(problem.map(str::to_owned), |button, reason| button.tooltip(reason))
                .on_click({
                    let owner = owner.clone();
                    move |_, window, cx| {
                        let _ = owner.update(cx, |desk, cx| desk.invoke(target.clone(), id, window, cx));
                    }
                })
        };
        let muted = cx.theme().muted_foreground;
        v_flex()
            .w_full()
            .p_3()
            .gap_4()
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(div().id("detail-pr-status-chip").test_support().child(compact_tag(tag).child(reading_text("detail-pr-state", state))))
                            .when(!pr.author.is_empty(), |row| {
                                row.child(reading_text("detail-pr-author", format!("By {}", pr.author)).text_size(ROW_META_FONT).text_color(muted))
                            })
                            .child(div().flex_1())
                            .child(action_button("detail-pr-approve", "Approve", "pr.approve"))
                            .child(action_button("detail-pr-merge", "Merge", "pr.merge:merge"))
                            .when(!pr.url.is_empty(), |row| {
                                let open = format!("open.url:{}", pr.url);
                                let target = target.clone();
                                row.child(
                                    Button::new("detail-pr-open")
                                        .small()
                                        .ghost()
                                        .icon(IconName::ExternalLink)
                                        .tooltip("Open in browser")
                                        .accessibility_label("Open in browser")
                                        .on_click({
                                            let owner = owner.clone();
                                            move |_, window, cx| {
                                                let _ = owner.update(cx, |desk, cx| desk.invoke(target.clone(), &open, window, cx));
                                            }
                                        }),
                                )
                            }),
                    )
                    .child(reading_text("detail-pr-title", pr.title.clone()).text_size(UI_FONT).font_semibold())
                    .child(
                        reading_text("detail-pr-branches", format!("{} → {}", pr.source, pr.target))
                            .text_size(ROW_META_FONT)
                            .text_color(muted)
                            .font_family(cx.theme().mono_font_family.clone()),
                    ),
            )
            .when(!pr.reviewers.is_empty(), |pane| {
                pane.child(v_flex().gap_1().child(section_label("Reviewers", cx)).children(pr.reviewers.iter().enumerate().map(|(ix, reviewer)| {
                    let label = match reviewer.state {
                        Some(ReviewState::Approved) => "Approved",
                        Some(ReviewState::ChangesRequested) => "Changes requested",
                        Some(ReviewState::Commented) => "Commented",
                        Some(ReviewState::Dismissed) => "Dismissed",
                        Some(ReviewState::Pending) => "Pending",
                        None => "",
                    };
                    h_flex().gap_2().text_size(UI_FONT).child(reading_text(("detail-pr-reviewer", ix), reviewer.name.clone())).when(!label.is_empty(), |row| {
                        row.child(reading_text(("detail-pr-reviewer-state", ix), label).text_size(ROW_META_FONT).text_color(muted))
                    })
                })))
            })
            .when_some(item, |pane, item| {
                pane.when(!item.tickets.is_empty(), |pane| {
                    pane.child(v_flex().gap_1().child(section_label("Linked Tickets", cx)).child(h_flex().flex_wrap().gap_1().children(
                        item.tickets.iter().enumerate().map(|(ix, key)| {
                            compact_tag(Tag::secondary().outline())
                                .child(reading_text(("detail-pr-ticket", ix), key.as_str().to_owned()).font_family(cx.theme().mono_font_family.clone()))
                        }),
                    )))
                })
                .when_some(item.worktree_path(), |pane, path| {
                    pane.child(
                        v_flex().gap_1().child(section_label("Worktree", cx)).child(
                            reading_text("detail-pr-worktree", path.to_string_lossy().into_owned())
                                .text_size(ROW_META_FONT)
                                .font_family(cx.theme().mono_font_family.clone()),
                        ),
                    )
                })
            })
            .child(v_flex().gap_1().child(section_label("Description", cx)).map(|section| {
                match &self.detail.pr_description {
                    Some(input) => section.child(
                        // A read-only editor still has internal padding even with no frame.
                        Textarea::new(input)
                            .small()
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .p_0()
                            .ml(-Size::Small.input_px())
                            .text_size(UI_FONT)
                            .line_height(px(20.))
                            .accessibility_id("detail-pr-description")
                            .aria_label("Description"),
                    ),
                    None => section.child(reading_text("detail-pr-description-empty", "No description").text_size(UI_FONT).text_color(muted)),
                }
            }))
            .child(v_flex().gap_1().child(section_label("Comments", cx)).when_some(comment_status, |section, status| {
                section.child(reading_text("detail-pr-comments-status", status).text_color(muted).text_size(UI_FONT))
            }))
            .into_any_element()
    }
}
