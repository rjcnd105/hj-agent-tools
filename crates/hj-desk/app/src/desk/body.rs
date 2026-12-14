//! Ticket descriptions and comments share one native reading surface.
mod assets;

use super::{HjDesk, ROW_META_FONT, UI_FONT, tabular_numbers};
use crate::model::{Backend, TicketConnection};
use assets::{Files, MAX_PREVIEW_BYTES, Preview};
use gpui_kit::base::{SelectableText, TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::ContextMenuExt as _,
    notification::NotificationType,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, AssetSource as _, BorderStyle, Bounds, ClipboardItem, Context, Corners, Edges, Element,
    ElementId, Entity, FocusHandle, FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, InteractiveElement as _, IntoElement,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseUpEvent, ObjectFit, PaintQuad, ParentElement as _, Pixels, Point, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, StyledText, Subscription, Task, TestSupportExt as _, TextRun, UnderlineStyle, WeakEntity,
    Window, div, img, prelude::FluentBuilder as _, px, transparent_black,
};
use hj_desk_core::{
    action::Target,
    ticket::{Attachment, BodyBlock as Block, BodySpan as Span, TicketBody},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, VecDeque},
    ops::Range,
    path::Path,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

const IMAGE_HEIGHT: f32 = 168.;
const READING_LINE: f32 = 20.;
const VIEWER_FONT: gpui_kit::Pixels = px(12.);
const OPEN: &str = "attachment.open";
const COPY: &str = "attachment.copy";
pub(super) const DECODED_CACHE_LIMIT: usize = 64 * 1024 * 1024;
const MAX_CACHED_IMAGES: usize = 32;

gpui_kit::actions!(ticket_viewer, [PreviousImage, NextImage]);
gpui_kit::assets::icon_assets!(BodyIcons, [Image, Paperclip]);

pub(super) fn attachment_icon(name: gpui_kit::assets::IconName) -> Icon {
    let svg = BodyIcons.load(name.path().as_ref()).expect("embedded attachment icon").expect("icon listed in BodyIcons");
    Icon::new(name).data(&svg).size(px(12.))
}

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("left", PreviousImage, Some("TicketImageViewer")), KeyBinding::new("right", NextImage, Some("TicketImageViewer"))]);
}

#[derive(Default)]
struct Previews {
    ready: VecDeque<(String, Preview)>,
    failed: BTreeSet<String>,
    bytes: usize,
}

impl Previews {
    fn get(&self, file: &Attachment) -> Option<Option<Preview>> {
        let id = file.id.as_ref()?;
        self.ready.iter().find(|(key, _)| key == id).map(|(_, preview)| Some(preview.clone())).or_else(|| self.failed.contains(id).then_some(None))
    }

    fn add(&mut self, id: String, preview: Option<Preview>) {
        if let Some(preview) = preview {
            self.bytes += preview.bytes();
            debug_assert!(self.bytes <= DECODED_CACHE_LIMIT);
            self.ready.push_back((id, preview));
        } else {
            self.failed.insert(id);
        }
    }

    fn remove(&mut self, index: usize, window: &mut Window) {
        if let Some((_, preview)) = self.ready.remove(index) {
            self.bytes -= preview.bytes();
            let _ = window.drop_image(preview.render);
        }
    }

    // Reserve the worst-case frame before dispatch, including while the worker holds it.
    // Only the viewer may displace a currently visible slot, so repaint cannot thrash.
    fn reserve(&mut self, pinned: impl Fn(&str) -> bool, viewer_requested: bool, window: &mut Window) -> bool {
        while self.bytes + MAX_PREVIEW_BYTES > DECODED_CACHE_LIMIT || self.ready.len() >= MAX_CACHED_IMAGES {
            let Some(victim) = self.ready.iter().position(|(id, _)| !pinned(id)).or_else(|| viewer_requested.then_some(0)) else { return false };
            self.remove(victim, window);
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Images {
    connection: Option<TicketConnection>,
    files: Option<Files>,
    // An LRU revisit can reuse the attachment index, but not the old viewport or viewer.
    generation: u64,
    order: Arc<[Attachment]>,
    previews: Rc<RefCell<Previews>>,
    visible: Vec<Attachment>,
    viewer: Option<(WeakEntity<Viewer>, Attachment)>,
    flight: Option<Task<()>>,
}

impl Images {
    pub(super) fn clear(&mut self, window: &mut Window) {
        self.generation += 1;
        let mut previews = self.previews.borrow_mut();
        while !previews.ready.is_empty() {
            previews.remove(0, window);
        }
        previews.failed.clear();
        self.connection = None;
        self.files = None;
        self.order = Arc::from([]);
        self.visible.clear();
        self.viewer = None;
        // The one running blocking job must finish before another can reserve memory.
        // Its old generation prevents it from publishing into the next view.
    }

    pub(super) fn sync(&mut self, connection: TicketConnection, order: Arc<[Attachment]>, backend: &Backend, window: &mut Window) {
        if self.connection.as_ref() == Some(&connection) && (Arc::ptr_eq(&self.order, &order) || self.order == order) {
            return;
        }
        self.clear(window);
        self.files = Some(Files::new(&backend.state_dir, connection.source.clone(), &connection.tracker));
        self.connection = Some(connection);
        self.order = order;
    }

    #[cfg(test)]
    pub(super) fn uses_index(&self, index: &Arc<[Attachment]>) -> bool {
        Arc::ptr_eq(&self.order, index)
    }

    fn next(&self, window: &mut Window) -> Option<Attachment> {
        if self.flight.is_some() {
            return None;
        }
        let viewer_file = self.viewer.as_ref().map(|(_, file)| file);
        let mut previews = self.previews.borrow_mut();
        let file = viewer_file.into_iter().chain(&self.visible).find(|file| previews.get(file).is_none())?;
        let pinned = |id: &str| viewer_file.into_iter().chain(&self.visible).any(|file| file.id.as_deref() == Some(id));
        previews.reserve(pinned, viewer_file == Some(file), window).then(|| file.clone())
    }

    pub(super) fn targets(&self) -> impl Iterator<Item = Target> + '_ {
        self.order.iter().map(|file| Target::Attachment { file: file.clone(), image_ready: self.preview(file).flatten().is_some() })
    }

    fn preview(&self, file: &Attachment) -> Option<Option<Preview>> {
        self.previews.borrow().get(file)
    }

    #[cfg(test)]
    pub(super) fn decoded_bytes(&self) -> usize {
        self.previews.borrow().bytes
    }
}

pub(super) fn collect_images<'a>(bodies: impl IntoIterator<Item = &'a TicketBody>) -> Vec<Attachment> {
    fn visit(blocks: &[Block], seen: &mut BTreeSet<String>, images: &mut Vec<Attachment>) {
        for block in blocks {
            match block {
                Block::Image { file } if file.can_preview() => {
                    if let Some(id) = &file.id
                        && seen.insert(id.clone())
                    {
                        images.push(file.clone());
                    }
                }
                Block::Quote { blocks } => visit(blocks, seen, images),
                Block::List { items, .. } => items.iter().for_each(|blocks| visit(blocks, seen, images)),
                _ => {}
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut images = Vec::new();
    for body in bodies {
        visit(&body.blocks, &mut seen, &mut images);
    }
    images
}

#[derive(Clone)]
pub(super) struct Document {
    owner: WeakEntity<HjDesk>,
    generation: u64,
    order: Arc<[Attachment]>,
    previews: Rc<RefCell<Previews>>,
    visible: Rc<RefCell<Vec<Attachment>>>,
}

impl Document {
    pub(super) fn new(owner: WeakEntity<HjDesk>, images: &Images) -> Self {
        Self { owner, generation: images.generation, order: images.order.clone(), previews: images.previews.clone(), visible: Rc::default() }
    }

    // The list may lay out overscan rows. Only slots prepainted within its clip
    // contribute demand; update once after the viewport has prepainted.
    pub(super) fn finish_viewport(&self, window: &mut Window, cx: &mut App) {
        if self.order.is_empty() {
            return;
        }
        let visible = std::mem::take(&mut *self.visible.borrow_mut());
        let (owner, generation) = (self.owner.clone(), self.generation);
        window.defer(cx, move |window, cx| {
            let _ = owner.update(cx, |desk, cx| {
                if desk.detail.images.generation == generation {
                    desk.detail.images.visible = visible;
                    desk.load_ticket_preview(window, cx);
                }
            });
        });
    }

    pub(super) fn draw(&self, id: &'static str, body: &TicketBody, empty: Option<&str>, cx: &App) -> AnyElement {
        let surface = v_flex().id(id).test_support().w_full().min_w_0().gap_2().text_size(UI_FONT).line_height(px(READING_LINE));
        if let Some(empty) = empty.filter(|_| body.is_empty()) {
            return surface.child(text_block(("ticket-body-block", 0usize), [Span::Text { text: empty.to_owned() }], false, &self.owner)).into_any_element();
        }
        // The wrapper gives assistive technology a stable comment body target;
        // the individual paragraphs are still exposed in document order.
        surface
            .when(empty.is_none(), |surface| surface.role(Role::Group).aria_label(body.plain_text()))
            .children(body.blocks.iter().enumerate().map(|(index, block)| self.block(("ticket-body-block", index), block, cx)))
            .into_any_element()
    }

    fn block(&self, id: impl Into<ElementId>, block: &Block, cx: &App) -> AnyElement {
        let id = id.into();
        let theme = cx.theme();
        match block {
            Block::Paragraph { spans } | Block::Heading { spans, .. } => text_block(id, spans, matches!(block, Block::Heading { .. }), &self.owner),
            Block::List { start, items } => v_flex()
                .id(id)
                .min_w_0()
                .gap_1()
                .children(items.iter().enumerate().map(|(index, blocks)| {
                    let marker = start.map_or_else(|| "•".to_owned(), |start| format!("{}.", start.saturating_add(index as u64)));
                    h_flex()
                        .id(("list-item", index))
                        .items_start()
                        .gap_2()
                        .child(div().min_w(px(12.)).text_right().text_color(theme.muted_foreground).child(marker))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .children(blocks.iter().enumerate().map(|(index, block)| self.block(("list-block", index), block, cx))),
                        )
                }))
                .into_any_element(),
            Block::Quote { blocks } => v_flex()
                .id(id)
                .min_w_0()
                .border_l_2()
                .border_color(theme.border)
                .pl_2()
                .gap_2()
                .children(blocks.iter().enumerate().map(|(index, block)| self.block(("quote-block", index), block, cx)))
                .into_any_element(),
            Block::Code { text } => div()
                .id(id.clone())
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .p_2()
                .font_family(theme.mono_font_family.clone())
                .line_height(gpui_kit::rems(16. / super::BASE_REM))
                .whitespace_nowrap()
                .child(SelectableText::new((id, "code-text"), text.clone()))
                .into_any_element(),
            Block::Rule => div().id(id).w_full().h(px(1.)).bg(theme.border).into_any_element(),
            Block::Table { header, rows } => v_flex()
                .id(id)
                .min_w_0()
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .overflow_hidden()
                .children(rows.iter().enumerate().map(|(row, cells)| {
                    h_flex()
                        .id(("table-row", row))
                        .items_stretch()
                        .when(row > 0, |element| element.border_t_1().border_color(theme.border))
                        .when(*header && row == 0, |element| element.bg(theme.secondary))
                        .children(cells.iter().enumerate().map(|(column, cell)| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .py_1()
                                .when(column > 0, |element| element.border_l_1().border_color(theme.border))
                                .child(text_block(("table-cell", column), cell, *header && row == 0, &self.owner))
                        }))
                }))
                .into_any_element(),
            Block::Image { file } if file.can_preview() => self.image(id, file, cx),
            Block::Image { file } | Block::Attachment { file } => file_chip(id, file, &self.owner, cx),
        }
    }

    fn image(&self, id: ElementId, file: &Attachment, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let state = self.previews.borrow().get(file);
        let (visible, attachment) = (self.visible.clone(), file.clone());
        let frame = v_flex()
            .on_children_prepainted(move |bounds, window, _| {
                if bounds.first().is_some_and(|slot| slot.intersects(&window.content_mask().bounds)) {
                    visible.borrow_mut().push(attachment.clone());
                }
            })
            .id(id)
            .test_support()
            .w_full()
            .min_w_0()
            .gap_1()
            .child({
                let slot = h_flex()
                    .id("ticket-image-slot")
                    .test_support()
                    .w_full()
                    .h(px(IMAGE_HEIGHT))
                    .flex_none()
                    .overflow_hidden()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .items_center()
                    .justify_center();
                match state {
                    Some(Some(preview)) => {
                        let target = Target::Attachment { file: file.clone(), image_ready: true };
                        let (menu_owner, click_owner) = (self.owner.clone(), self.owner.clone());
                        let file = file.clone();
                        let ring = theme.ring;
                        let hover = theme.link;
                        let image = img(preview.render.clone()).size_full().object_fit(ObjectFit::Contain);
                        let image = if cx.reduce_motion() {
                            image.into_any_element()
                        } else {
                            image
                                .with_animation(("ticket-image-fade", preview.render.id.0), Animation::new(Duration::from_millis(140)), |image, progress| {
                                    image.opacity(progress)
                                })
                                .into_any_element()
                        };
                        slot.role(Role::Button)
                            .aria_label(format!("View {}", file.name))
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(move |slot| slot.border_color(hover))
                            .active(move |slot| slot.border_color(ring))
                            .focus_visible(move |slot| slot.border_color(ring))
                            .on_click(move |_, window, cx| {
                                let _ = click_owner.update(cx, |desk, cx| desk.open_ticket_image(&file, window, cx));
                            })
                            .child(image)
                            .context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu_owner, window, cx))
                            .into_any_element()
                    }
                    Some(None) => slot.px_2().child(file_chip("image-download-failed", file, &self.owner, cx)).into_any_element(),
                    None => slot
                        .gap_2()
                        .text_color(theme.muted_foreground)
                        .child(attachment_icon(gpui_kit::assets::IconName::Image))
                        .child("Loading image…")
                        .into_any_element(),
                }
            });
        frame
            .child(
                div()
                    .text_size(ROW_META_FONT)
                    .line_height(px(14.))
                    .text_color(theme.muted_foreground)
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .child(file.name.clone()),
            )
            .into_any_element()
    }
}

fn text_block(id: impl Into<ElementId>, spans: impl AsRef<[Span]>, heading: bool, owner: &WeakEntity<HjDesk>) -> AnyElement {
    let id = id.into();
    let spans = spans.as_ref();
    if let [Span::Text { text }] = spans {
        let text = SharedString::from(text.as_str());
        return div()
            .id(id.clone())
            .test_support()
            .role(Role::Label)
            .aria_label(text.clone())
            .min_w_0()
            .whitespace_normal()
            .when(heading, |row| row.font_semibold())
            .child(SelectableText::new((id, "text"), text))
            .into_any_element();
    }
    let owner = owner.clone();
    div()
        .id(id.clone())
        .test_support()
        .min_w_0()
        .whitespace_normal()
        .when(heading, |row| row.font_semibold())
        .child(RichLine { id: (id, "rich").into(), spans: spans.to_vec(), heading, owner })
        .into_any_element()
}

#[derive(IntoElement)]
struct RichLine {
    id: ElementId,
    spans: Vec<Span>,
    heading: bool,
    owner: WeakEntity<HjDesk>,
}

impl gpui_kit::RenderOnce for RichLine {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = window.text_style();
        let mut base = style.font();
        if self.heading {
            base.weight = FontWeight::SEMIBOLD;
        }
        let theme = cx.theme();
        let mut rich = Runs {
            text: String::new(),
            runs: Vec::new(),
            links: Vec::new(),
            mono: theme.mono_font_family.clone(),
            accent: theme.link,
            mention_fill: theme.info.opacity(0.12),
        };
        rich.push(&self.spans, TextRun { font: base, color: style.color, ..Default::default() });
        let text: SharedString = rich.text.into();
        let styled = StyledText::new(text.clone()).with_runs(rich.runs);
        SelectableRichText { id: self.id, text, styled, links: rich.links, owner: self.owner }
    }
}

struct OwnedRichSelection {
    handle: TextSelectionHandle,
    _refresh: Subscription,
    pressed_link: Rc<Cell<Option<usize>>>,
}

struct SelectableRichText {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
    links: Vec<(Range<usize>, String)>,
    owner: WeakEntity<HjDesk>,
}

impl Element for SelectableRichText {
    type RequestLayoutState = (TextSelectionHandle, Rc<Cell<Option<usize>>>);
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (handle, pressed_link) =
            window.with_element_state(global_id.expect("SelectableRichText requires a stable element id"), |retained: Option<OwnedRichSelection>, window| {
                let retained = retained.unwrap_or_else(|| {
                    let handle = TextSelectionHandle::new(self.text.clone(), cx);
                    let refresh = handle.refresh_window_on_change(window, cx);
                    OwnedRichSelection { handle, _refresh: refresh, pressed_link: Rc::new(Cell::new(None)) }
                });
                ((retained.handle.clone(), retained.pressed_link.clone()), retained)
            });
        let (layout_id, ()) = self.styled.request_layout(global_id, inspector_id, window, cx);
        (layout_id, (handle, pressed_link))
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (handle, _): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled.prepaint(global_id, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds).with_text_bounds(vec![bounds]).with_rendered_element(handle, window, cx);
        handle.register(registration, window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (handle, pressed_link): &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();
        let projection = handle.update_runs(&[TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)], cx);
        let color = cx.theme().selection;
        for range in projection.ranges().iter().flatten().cloned() {
            if let (Some(start), Some(end)) = (layout.position_for_index(range.start), layout.position_for_index(range.end)) {
                let line_height = layout.line_height();
                let mut quads = Vec::new();
                if start.y == end.y {
                    quads.push(Bounds::from_corners(start, Point::new(end.x, end.y + line_height)));
                } else {
                    let b = layout.bounds();
                    quads.push(Bounds::from_corners(start, Point::new(b.right(), start.y + line_height)));
                    if end.y > start.y + line_height {
                        quads.push(Bounds::from_corners(Point::new(b.left(), start.y + line_height), Point::new(b.right(), end.y)));
                    }
                    quads.push(Bounds::from_corners(Point::new(b.left(), end.y), Point::new(end.x, end.y + line_height)));
                }
                for quad in quads {
                    window.paint_quad(PaintQuad {
                        bounds: quad,
                        background: color.into(),
                        corner_radii: Corners::default(),
                        border_widths: Edges::default(),
                        border_color: transparent_black(),
                        border_style: BorderStyle::default(),
                    });
                }
            }
        }
        self.styled.paint(global_id, inspector_id, bounds, &mut (), &mut (), window, cx);
        if !self.links.is_empty() {
            let links = self.links.clone();
            let hitbox = hitbox.clone();
            let pressed_down = pressed_link.clone();
            let down_layout = layout.clone();
            let down_links = links.clone();
            let down_hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                if phase.bubble() && event.button == MouseButton::Left && down_hitbox.is_hovered(window) {
                    let hit = down_layout.index_for_position(event.position).ok().and_then(|ix| down_links.iter().position(|(range, _)| range.contains(&ix)));
                    pressed_down.set(hit);
                }
            });
            let pressed_up = pressed_link.clone();
            let owner = self.owner.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase.bubble()
                    && event.button == MouseButton::Left
                    && let Some(target) = pressed_up.take()
                    && !TextSelection::has_selection(window, cx)
                    && hitbox.is_hovered(window)
                    && layout.index_for_position(event.position).ok().is_some_and(|ix| links[target].0.contains(&ix))
                {
                    open_link(&owner, &links[target].1, cx);
                }
            });
        }
    }
}

struct Runs {
    text: String,
    runs: Vec<TextRun>,
    links: Vec<(Range<usize>, String)>,
    mono: SharedString,
    accent: gpui_kit::Hsla,
    mention_fill: gpui_kit::Hsla,
}

impl Runs {
    fn push(&mut self, spans: &[Span], style: TextRun) {
        for span in spans {
            let mut style = style.clone();
            let text = match span {
                Span::Strong { spans } => {
                    style.font.weight = FontWeight::SEMIBOLD;
                    self.push(spans, style);
                    continue;
                }
                Span::Emphasis { spans } => {
                    style.font.style = FontStyle::Italic;
                    self.push(spans, style);
                    continue;
                }
                Span::Code { text } => {
                    style.font.family = self.mono.clone();
                    text
                }
                Span::Link { label, url } => {
                    let start = self.text.len();
                    style.color = self.accent;
                    style.underline = Some(UnderlineStyle { thickness: px(1.), ..Default::default() });
                    self.push(label, style);
                    if self.text.len() > start {
                        self.links.push((start..self.text.len(), url.clone()));
                    }
                    continue;
                }
                Span::Mention { text } => {
                    style.background_color = Some(self.mention_fill);
                    text
                }
                Span::Text { text } => text,
                Span::Break => "\n",
            };
            if !text.is_empty() {
                self.text.push_str(text);
                style.len = text.len();
                self.runs.push(style);
            }
        }
    }
}

fn open_link(owner: &WeakEntity<HjDesk>, url: &str, cx: &mut App) {
    if (url.starts_with("https://") || url.starts_with("http://")) && owner.upgrade().is_some_and(|desk| !desk.read(cx).demo) {
        cx.open_url(url);
    }
}

fn file_chip(id: impl Into<ElementId>, file: &Attachment, owner: &WeakEntity<HjDesk>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let size = file.size.map(|size| {
        if size >= 1 << 20 {
            format!("{:.1} MB", size as f64 / 1048576.)
        } else if size >= 1024 {
            format!("{} KB", size.div_ceil(1024))
        } else {
            format!("{size} B")
        }
    });
    let label = size.as_ref().map_or_else(|| file.name.clone(), |size| format!("{} · {size}", file.name));
    let chip = h_flex()
        .id(id)
        .test_support()
        .min_w_0()
        .max_w_full()
        .flex_none()
        .h_6()
        .px_2()
        .gap_1()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .aria_label(label.clone())
        .text_size(UI_FONT)
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(attachment_icon(gpui_kit::assets::IconName::Paperclip).text_color(theme.muted_foreground))
        .child(div().min_w_0().truncate().text_ellipsis_middle().child(file.name.clone()))
        .when_some(size, |chip, size| {
            chip.child(div().flex_none().text_size(ROW_META_FONT).text_color(theme.muted_foreground).font_features(tabular_numbers()).child(size))
        });
    if file.browser_url.is_some() {
        let target = Target::Attachment { file: file.clone(), image_ready: false };
        let owner = owner.clone();
        let (hover, active, ring) = (theme.list_hover, theme.secondary_active, theme.ring);
        chip.role(Role::Button)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |chip| chip.bg(hover))
            .active(move |chip| chip.bg(active))
            .focus_visible(move |chip| chip.border_color(ring))
            .on_click(move |_, window, cx| {
                let _ = owner.update(cx, |desk, cx| desk.invoke(target.clone(), OPEN, window, cx));
            })
            .into_any_element()
    } else {
        chip.role(Role::Label).text_color(theme.muted_foreground).into_any_element()
    }
}

struct Viewer {
    focus: FocusHandle,
    owner: WeakEntity<HjDesk>,
    generation: u64,
    order: Arc<[Attachment]>,
    index: usize,
}

impl Viewer {
    fn step(&mut self, offset: isize, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.index.saturating_add_signed(offset).min(self.order.len() - 1);
        if next != self.index {
            self.index = next;
            let viewer_id = cx.entity_id();
            let _ = self.owner.update(cx, |desk, cx| {
                if let Some((viewer, file)) = &mut desk.detail.images.viewer
                    && viewer.entity_id() == viewer_id
                {
                    *file = self.order[next].clone();
                    desk.load_ticket_preview(window, cx);
                }
            });
            self.focus.focus(window, cx);
            cx.notify();
        }
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let file = &self.order[self.index];
        let state = self.owner.upgrade().and_then(|desk| {
            let images = &desk.read(cx).detail.images;
            if images.generation == self.generation { images.preview(file) } else { Some(None) }
        });
        let ready = state.as_ref().is_some_and(Option::is_some);
        let target = Target::Attachment { file: file.clone(), image_ready: ready };
        let open_owner = self.owner.clone();
        let copy_owner = self.owner.clone();
        let open_target = target.clone();
        let theme = cx.theme();
        let height = (window.viewport_size().height - px(184.)).clamp(px(140.), px(760.));
        let stage = h_flex()
            .w_full()
            .h(height)
            .justify_center()
            .items_center()
            .overflow_hidden()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary);
        let stage = match state {
            Some(Some(preview)) => stage.child(img(preview.render).size_full().object_fit(ObjectFit::Contain)),
            Some(None) => stage.child("Image preview unavailable"),
            None => stage.child("Loading image…"),
        };
        v_flex()
            .id("ticket-image-viewer")
            .test_support()
            .key_context("TicketImageViewer")
            .track_focus(&self.focus)
            .tab_index(0)
            .gap_3()
            .text_size(VIEWER_FONT)
            .on_action(cx.listener(|viewer, _: &PreviousImage, window, cx| viewer.step(-1, window, cx)))
            .on_action(cx.listener(|viewer, _: &NextImage, window, cx| viewer.step(1, window, cx)))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_middle()
                            .id("ticket-viewer-filename")
                            .test_support()
                            .aria_label(file.name.clone())
                            .font_semibold()
                            .child(file.name.clone()),
                    )
                    .child(div().text_size(ROW_META_FONT).text_color(theme.muted_foreground).font_features(tabular_numbers()).child(format!(
                        "{} / {}",
                        self.index + 1,
                        self.order.len()
                    ))),
            )
            .child(stage)
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("ticket-image-previous")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronLeft)
                                    .disabled(self.index == 0)
                                    .tooltip("Previous image")
                                    .accessibility_label("Previous image")
                                    .on_click(cx.listener(|viewer, _, window, cx| viewer.step(-1, window, cx))),
                            )
                            .child(
                                Button::new("ticket-image-next")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronRight)
                                    .disabled(self.index + 1 >= self.order.len())
                                    .tooltip("Next image")
                                    .accessibility_label("Next image")
                                    .on_click(cx.listener(|viewer, _, window, cx| viewer.step(1, window, cx))),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("ticket-image-open-browser")
                                    .small()
                                    .ghost()
                                    .icon(IconName::ExternalLink)
                                    .accessibility_label("Open in browser")
                                    .child(div().text_size(VIEWER_FONT).child("Open in browser"))
                                    .disabled(file.browser_url.is_none())
                                    .on_click(move |_, window, cx| {
                                        let _ = open_owner.update(cx, |desk, cx| desk.invoke(open_target.clone(), OPEN, window, cx));
                                    }),
                            )
                            .child(
                                Button::new("ticket-image-copy")
                                    .small()
                                    .outline()
                                    .icon(IconName::Copy)
                                    .accessibility_label("Copy image")
                                    .child(div().text_size(VIEWER_FONT).child("Copy image"))
                                    .disabled(!ready)
                                    .on_click(move |_, window, cx| {
                                        let _ = copy_owner.update(cx, |desk, cx| desk.invoke(target.clone(), COPY, window, cx));
                                    }),
                            ),
                    ),
            )
    }
}

impl HjDesk {
    fn load_ticket_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let images = &mut self.detail.images;
        let Some(files) = images.files.clone() else { return };
        let Some(file) = images.next(window) else { return };
        let Some(id) = file.id.clone() else { return };
        let (generation, backend) = (images.generation, session.backend.clone());
        images.flight = Some(cx.spawn_in(window, async move |owner, cx| {
            let preview = cx.background_spawn(async move { files.preview(&backend, &file) }).await;
            let _ = owner.update_in(cx, |desk, window, cx| {
                let images = &mut desk.detail.images;
                images.flight = None;
                if images.generation == generation {
                    images.previews.borrow_mut().add(id, preview);
                }
                if let Some((viewer, _)) = &images.viewer {
                    let _ = viewer.update(cx, |_, cx| cx.notify());
                }
                // Inline demand is recalculated from the next frame, not queued from an old viewport.
                // The viewer can change pages while a request is already in flight.
                if images.viewer.as_ref().is_some_and(|(_, file)| images.preview(file).is_none()) {
                    desk.load_ticket_preview(window, cx);
                }
                cx.notify();
            });
        }));
    }

    fn open_ticket_image(&mut self, image: &Attachment, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.detail.images.order.clone();
        let Some(index) = order.iter().position(|file| file == image) else { return };
        let owner = cx.entity().downgrade();
        let viewer_owner = owner.clone();
        let generation = self.detail.images.generation;
        let viewer: Entity<Viewer> = cx.new(|cx| Viewer { focus: cx.focus_handle(), owner: viewer_owner, generation, order, index });
        let viewer_id = viewer.entity_id();
        self.detail.images.viewer = Some((viewer.downgrade(), image.clone()));
        self.load_ticket_preview(window, cx);
        window.open_dialog(cx, move |dialog, window, _| {
            let width = (window.viewport_size().width - px(64.)).clamp(px(340.), px(1000.));
            let owner = owner.clone();
            dialog.title("Ticket image").width(width).child(viewer.clone()).on_close(move |_, _, cx| {
                let _ = owner.update(cx, |desk, _| {
                    let images = &mut desk.detail.images;
                    if images.viewer.as_ref().is_some_and(|(viewer, _)| viewer.entity_id() == viewer_id) {
                        images.viewer = None;
                    }
                });
            })
        });
    }

    pub(super) fn write_ticket_image(&mut self, file: Attachment, save: bool, success_toast: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let images = &self.detail.images;
        let Some((preview, files)) = images.preview(&file).flatten().zip(images.files.as_ref()) else { return };
        let (format, files, backend) = (preview.format, files.clone(), session.backend.clone());
        let picker = save.then(|| {
            let name = Path::new(&file.name).file_name().and_then(|name| name.to_str()).unwrap_or("image");
            let folder = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
            cx.prompt_for_new_path(&folder, Some(name))
        });
        cx.spawn_in(window, async move |desk, cx| {
            let path = if let Some(picker) = picker {
                let Ok(Ok(Some(path))) = picker.await else { return };
                Some(path)
            } else {
                None
            };
            let image = cx
                .background_spawn(async move {
                    let image = files.image(&backend, &file, format).ok_or_else(|| anyhow::anyhow!("Image is no longer available"))?;
                    if let Some(path) = path {
                        std::fs::write(path, &image.bytes).map_err(|_| anyhow::anyhow!("Could not save the image"))?;
                        Ok(None)
                    } else {
                        Ok::<_, anyhow::Error>(Some(image))
                    }
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| match image {
                Ok(Some(image)) => cx.write_to_clipboard(ClipboardItem::new_image(&image)),
                Ok(None) if success_toast => window.push_notification(super::menus::action_toast(NotificationType::Success, "Image saved".into()), cx),
                Ok(None) => {}
                Err(error) => desk.action_error(error, window, cx),
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, test::TestWindowExt as _};

    #[gpui_kit::test]
    fn jira_mention_highlight_preserves_drag_copy(cx: &mut TestAppContext) {
        struct Comment(FocusHandle);
        impl gpui_kit::Render for Comment {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().track_focus(&self.0).w(px(320.)).text_color(cx.theme().foreground).child(text_block(
                    "mention-test-line",
                    vec![Span::Text { text: "Ask ".into() }, Span::Mention { text: "@알림봇(alert-bot)".into() }, Span::Text { text: " to verify.".into() }],
                    false,
                    &WeakEntity::new_invalid(),
                ))
            }
        }
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| cx.new(|cx| Comment(cx.focus_handle())))
        });
        let (handle, comment) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, window, cx| {
            let focus = comment.read(cx).0.clone();
            focus.focus(window, cx);
            window.render_frame(cx);
            let bounds = window.find("mention-test-line").bounds();
            let scale = window.scale_factor();
            let tint: gpui_kit::Background = cx.theme().info.opacity(0.12).into();
            assert!(
                window.painted_quads().iter().any(|quad| {
                    quad.background == tint && bounds.scale(scale).contains(&quad.bounds.center()) && quad.bounds.size.width < bounds.scale(scale).size.width
                }),
                "the mention needs its own inline tint"
            );
            window.drag(Point::new(bounds.left(), bounds.center().y), Point::new(bounds.right() - px(1.), bounds.center().y), cx);
            let expected = "Ask @알림봇(alert-bot) to verify.";
            assert_eq!(TextSelection::selected_text(window, cx), expected);
            window.press(if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" }, cx);
            assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some(expected));
        })
        .unwrap();
    }
}
