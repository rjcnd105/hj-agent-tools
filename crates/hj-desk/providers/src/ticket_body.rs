//! Map service documents to Ticket Body blocks, without loading any remote content.

use hj_desk_core::ticket::{Attachment, BodyBlock as Block, BodySpan as Span, TicketBody};
use html5ever::{QualName, local_name, namespace_url, ns, tendril::TendrilSink as _};
use markdown::mdast::Node;
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

const MAX_DEPTH: usize = 64;
const LINEAR_UPLOADS: &str = "uploads.linear.app";
const WIKI_ACCOUNT_MENTION: &str = "[~accountid:";
const UNKNOWN_MENTION: &str = "@user";

fn link(raw: &str, base: Option<&Url>) -> Option<Url> {
    let mut url = Url::parse(raw).ok().or_else(|| base?.join(raw).ok())?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.query_pairs().any(|(name, _)| {
        let name = name.to_ascii_lowercase();
        name.contains("token")
            || name.contains("signature")
            || name.starts_with("x-amz-")
            || name.starts_with("x-goog-")
            || matches!(name.as_str(), "key" | "auth" | "sig" | "jwt")
    }) {
        url.set_query(None);
    }
    Some(url)
}

fn without_query(mut url: Url) -> Url {
    url.set_query(None);
    url.set_fragment(None);
    url
}

fn filename(url: &Url) -> Option<String> {
    let last = url.path_segments()?.next_back()?.trim();
    (!last.is_empty()).then(|| percent_decode_str(last).decode_utf8_lossy().into_owned())
}

fn fallback_file(name: String, browser_url: Option<Url>) -> Attachment {
    Attachment { id: None, name, mime: String::new(), size: None, browser_url: browser_url.map(String::from) }
}

fn image_mime(name: &str) -> &str {
    match name.rsplit('.').next().map(str::to_ascii_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "",
    }
}

pub(super) fn linear_upload(raw: &str) -> Option<Url> {
    let url = link(raw, None)?;
    (url.scheme() == "https" && url.host_str() == Some(LINEAR_UPLOADS) && url.port().is_none() && url.path() != "/").then(|| without_query(url))
}

fn linear_file(raw: &str, label: &str, image: bool) -> Attachment {
    let upload = linear_upload(raw);
    let url = upload.clone().or_else(|| link(raw, None).map(without_query));
    let name = url.as_ref().and_then(filename).or_else(|| (!label.is_empty()).then(|| label.to_owned())).unwrap_or_else(|| "Image".to_owned());
    let mime = image_mime(&name);
    // Linear can return an image upload URL without a filename extension. The decoder still validates the bytes.
    let mime = if image && mime.is_empty() && !name.contains('.') { "image/*" } else { mime };
    Attachment { id: upload.map(String::from), mime: mime.to_owned(), name, size: None, browser_url: url.map(String::from) }
}

/// Image and file breaks are explicit: the paragraphs on either side hold their original reading order.
enum Part {
    Span(Span),
    Block(Block),
}

fn collect_blocks(parts: impl IntoIterator<Item = Part>) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut spans = Vec::new();
    let flush = |blocks: &mut Vec<Block>, spans: &mut Vec<Span>| {
        let first = spans.iter().position(|span| !matches!(span, Span::Text { text } if text.trim().is_empty()));
        if let Some(first) = first {
            let last = spans.iter().rposition(|span| !matches!(span, Span::Text { text } if text.trim().is_empty())).unwrap();
            blocks.push(Block::Paragraph { spans: spans.drain(first..=last).collect() });
        }
        spans.clear();
    };
    for part in parts {
        match part {
            Part::Span(span) => spans.push(span),
            Part::Block(block) => {
                flush(&mut blocks, &mut spans);
                blocks.push(block);
            }
        }
    }
    flush(&mut blocks, &mut spans);
    blocks
}

fn paragraphs_as_parts(parts: Vec<Part>, wrap: impl Fn(Vec<Span>) -> Span) -> Vec<Part> {
    let mut output = Vec::new();
    let mut spans = Vec::new();
    for part in parts {
        match part {
            Part::Span(span) => spans.push(span),
            Part::Block(block) => {
                if !spans.is_empty() {
                    output.push(Part::Span(wrap(std::mem::take(&mut spans))));
                }
                output.push(Part::Block(block));
            }
        }
    }
    if !spans.is_empty() {
        output.push(Part::Span(wrap(spans)));
    }
    output
}

fn append_attachments(block: &Block, attachments: &mut Vec<Part>) {
    match block {
        Block::Image { .. } | Block::Attachment { .. } => attachments.push(Part::Block(block.clone())),
        Block::Quote { blocks } => blocks.iter().for_each(|block| append_attachments(block, attachments)),
        Block::List { items, .. } => items.iter().flatten().for_each(|block| append_attachments(block, attachments)),
        _ => {}
    }
}

fn cell(parts: Vec<Part>) -> Vec<Span> {
    parts
        .into_iter()
        .map(|part| match part {
            Part::Span(span) => span,
            Part::Block(Block::Image { file } | Block::Attachment { file }) => Span::Text { text: file.name },
            Part::Block(block) => Span::Text { text: TicketBody { blocks: vec![block] }.plain_text() },
        })
        .collect()
}

pub(super) fn linear(markdown: &str) -> TicketBody {
    let Ok(tree) = markdown::to_mdast(markdown, &markdown::ParseOptions::gfm()) else { return markdown.into() };
    fn definitions<'a>(node: &'a Node, found: &mut BTreeMap<&'a str, &'a str>, depth: usize) {
        if depth >= MAX_DEPTH {
            return;
        }
        if let Node::Definition(def) = node {
            found.entry(&def.identifier).or_insert(&def.url);
        } else if let Some(children) = node.children() {
            for child in children {
                definitions(child, found, depth + 1);
            }
        }
    }
    let mut refs = BTreeMap::new();
    definitions(&tree, &mut refs, 0);
    TicketBody { blocks: collect_blocks(markdown_parts(&tree, &refs, 0)) }
}

fn markdown_parts(node: &Node, refs: &BTreeMap<&str, &str>, depth: usize) -> Vec<Part> {
    if depth >= MAX_DEPTH {
        return Vec::new();
    }
    let parts = |node: &Node| node.children().into_iter().flatten().flat_map(|child| markdown_parts(child, refs, depth + 1)).collect::<Vec<_>>();
    let wrap_link = |raw: &str, parts: Vec<Part>| match link(raw, None) {
        Some(url) => paragraphs_as_parts(parts, |label| Span::Link { label, url: url.as_str().to_owned() }),
        None => parts,
    };
    let part = match node {
        Node::Root(_) | Node::ListItem(_) => return parts(node),
        Node::Paragraph(_) => return collect_blocks(parts(node)).into_iter().map(Part::Block).collect(),
        Node::Heading(heading) => Part::Block(Block::Heading { level: heading.depth, spans: cell(parts(node)) }),
        Node::Blockquote(_) => Part::Block(Block::Quote { blocks: collect_blocks(parts(node)) }),
        Node::List(list) => Part::Block(Block::List {
            start: list.ordered.then(|| u64::from(list.start.unwrap_or(1))),
            items: list.children.iter().map(|child| collect_blocks(parts(child))).collect(),
        }),
        Node::Table(table) => Part::Block(Block::Table {
            header: true,
            rows: table.children.iter().filter_map(Node::children).map(|row| row.iter().map(|child| cell(parts(child))).collect()).collect(),
        }),
        Node::Code(code) => Part::Block(Block::Code { text: code.value.clone() }),
        Node::ThematicBreak(_) => Part::Block(Block::Rule),
        Node::Image(image) => Part::Block(Block::Image { file: linear_file(&image.url, &image.alt, true) }),
        Node::ImageReference(image) => Part::Block(Block::Image {
            file: refs.get(image.identifier.as_str()).map_or_else(|| fallback_file(image.alt.clone(), None), |url| linear_file(url, &image.alt, true)),
        }),
        Node::Link(link) if linear_upload(&link.url).is_some() => Part::Block(Block::Attachment { file: linear_file(&link.url, "", false) }),
        Node::Link(link) => return wrap_link(&link.url, parts(node)),
        Node::LinkReference(reference) => match refs.get(reference.identifier.as_str()) {
            Some(url) if linear_upload(url).is_some() => Part::Block(Block::Attachment { file: linear_file(url, "", false) }),
            Some(url) => return wrap_link(url, parts(node)),
            None => return parts(node),
        },
        Node::Text(text) => Part::Span(Span::Text { text: text.value.clone() }),
        Node::Strong(_) => return paragraphs_as_parts(parts(node), |spans| Span::Strong { spans }),
        Node::Emphasis(_) => return paragraphs_as_parts(parts(node), |spans| Span::Emphasis { spans }),
        Node::InlineCode(code) => Part::Span(Span::Code { text: code.value.clone() }),
        Node::Break(_) => Part::Span(Span::Break),
        Node::Html(html) => Part::Span(Span::Text { text: html.value.clone() }),
        _ => return parts(node),
    };
    vec![part]
}

fn wiki_text(raw: &str) -> Vec<Block> {
    let mut blocks = TicketBody::from(raw).blocks;
    if !raw.contains(WIKI_ACCOUNT_MENTION) {
        return blocks;
    }
    for block in &mut blocks {
        let Block::Paragraph { spans } = block else { continue };
        let [Span::Text { text }] = spans.as_slice() else { continue };
        let mut parts = Vec::new();
        let mut segment_start = 0;
        let mut plain_start = 0;
        for segment in text.split_inclusive(']') {
            let segment_end = segment_start + segment.len();
            let mention = segment.strip_suffix(']').and_then(|s| s.rsplit_once(WIKI_ACCOUNT_MENTION));
            if let Some((before, _)) = mention.filter(|(_, id)| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))) {
                let mention_start = segment_start + before.len();
                if plain_start < mention_start {
                    parts.push(Span::Text { text: text[plain_start..mention_start].to_owned() });
                }
                // Wiki contains an account identifier but no human-readable display name.
                parts.push(Span::Mention { text: UNKNOWN_MENTION.into() });
                plain_start = segment_end;
            }
            segment_start = segment_end;
        }
        if !parts.is_empty() {
            if plain_start < text.len() {
                parts.push(Span::Text { text: text[plain_start..].to_owned() });
            }
            *spans = parts;
        }
    }
    blocks
}

pub(super) struct JiraDocument<'a> {
    base: Option<Url>,
    files: &'a [Attachment],
    referenced: BTreeSet<String>,
    issue_url: &'a str,
}

impl<'a> JiraDocument<'a> {
    pub(super) fn new(host: &str, issue_url: &'a str, files: &'a [Attachment]) -> Self {
        Self { base: Url::parse(host).ok(), files, referenced: BTreeSet::new(), issue_url }
    }

    pub(super) fn body(&mut self, rendered: Option<&str>, raw: &str) -> TicketBody {
        let blocks = match rendered {
            Some(html) => {
                let dom = html5ever::parse_fragment(RcDom::default(), Default::default(), QualName::new(None, ns!(html), local_name!("div")), vec![]).one(html);
                collect_blocks(self.html_parts(&dom.document, 0))
            }
            None => self.wiki_images(raw),
        };
        TicketBody { blocks }
    }

    pub(super) fn unreferenced(&self) -> impl Iterator<Item = Block> + '_ {
        self.files.iter().filter(|file| file.id.as_ref().is_some_and(|id| !self.referenced.contains(id))).cloned().map(|file| Block::Attachment { file })
    }

    fn file(&mut self, id: Option<&str>, src: Option<&str>, name: Option<&str>) -> Option<Attachment> {
        let url = src.and_then(|src| link(src, self.base.as_ref()));
        let id = id.or_else(|| {
            let url = url.as_ref()?;
            if url.origin() != self.base.as_ref()?.origin() {
                return None;
            }
            let path = url.path();
            let id = if let Some(id) = path.strip_prefix("/rest/api/2/attachment/content/").or_else(|| path.strip_prefix("/rest/api/3/attachment/content/")) {
                id
            } else {
                let tail = path.strip_prefix("/secure/attachment/").or_else(|| path.strip_prefix("/secure/thumbnail/"))?;
                tail.split('/').next()?
            };
            Some(id)
        });
        let file = id.and_then(|id| self.files.iter().find(|file| file.id.as_deref() == Some(id))).or_else(|| {
            if src.is_some() {
                return None;
            }
            let name = name.filter(|name| !name.is_empty()).map(str::to_owned)?;
            let mut matches = self.files.iter().filter(|file| file.name == name);
            let file = matches.next()?;
            matches.next().is_none().then_some(file)
        })?;
        if let Some(id) = &file.id {
            self.referenced.insert(id.clone());
        }
        Some(file.clone())
    }

    fn wiki_images(&mut self, raw: &str) -> Vec<Block> {
        // The documented expansion is preferred. A response without it still
        // preserves plain text and resolves obvious wiki file references.
        let mut blocks = Vec::new();
        let mut cursor = 0;
        let mut text_start = 0;
        while let Some(open) = raw[cursor..].find('!').map(|pos| cursor + pos) {
            let Some(close) = raw[open + 1..].find('!').map(|pos| open + 1 + pos) else { break };
            let spec = &raw[open + 1..close];
            let name = spec.split('|').next().unwrap_or_default();
            if name.is_empty() || name.contains('\n') || (!name.contains('.') && self.files.iter().all(|file| file.name != name)) {
                cursor = open + 1;
                continue;
            }
            blocks.extend(wiki_text(&raw[text_start..open]));
            let file = self.file(None, None, Some(name)).unwrap_or_else(|| fallback_file(name.to_owned(), link(self.issue_url, None)));
            blocks.push(Block::Image { file });
            text_start = close + 1;
            cursor = text_start;
        }
        blocks.extend(wiki_text(&raw[text_start..]));
        blocks
    }

    fn html_parts(&mut self, node: &Handle, depth: usize) -> Vec<Part> {
        if depth >= MAX_DEPTH {
            return Vec::new();
        }
        let NodeData::Element { name, attrs, .. } = &node.data else {
            return match &node.data {
                NodeData::Text { contents } => {
                    let mut text = String::new();
                    let mut desk = false;
                    for c in contents.borrow().chars() {
                        if matches!(c, ' ' | '\n' | '\r' | '\t' | '\x0c') {
                            if !desk {
                                text.push(' ');
                            }
                            desk = true;
                        } else {
                            text.push(c);
                            desk = false;
                        }
                    }
                    vec![Part::Span(Span::Text { text })]
                }
                NodeData::Document => self.html_children(node, depth),
                _ => Vec::new(),
            };
        };
        let attrs = attrs.borrow();
        let attr = |key: &str| attrs.iter().find(|a| a.name.local.as_ref() == key).map(|a| a.value.as_ref());
        let tag = name.local.as_ref();
        if matches!(tag, "a" | "span")
            && (attr("data-mention-id").is_some()
                || attr("class").is_some_and(|class| class.split_ascii_whitespace().any(|name| matches!(name, "user-hover" | "mention"))))
        {
            let text = html_text(node, depth);
            let label = text.trim();
            let account = attr("data-mention-id").or_else(|| attr("data-account-id"));
            let label_is_id = account.is_some_and(|id| label.trim_start_matches('@') == id);
            let text = if label.is_empty() || label_is_id || (label.starts_with(WIKI_ACCOUNT_MENTION) && label.ends_with(']')) {
                UNKNOWN_MENTION.into()
            } else {
                text
            };
            return vec![Part::Span(Span::Mention { text })];
        }
        let part = match tag {
            "script" | "style" | "iframe" | "svg" | "template" => return Vec::new(),
            "p" | "div" | "section" => return collect_blocks(self.html_children(node, depth)).into_iter().map(Part::Block).collect(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                Part::Block(Block::Heading { level: tag.as_bytes()[1] - b'0', spans: cell(self.html_children(node, depth)) })
            }
            "pre" => Part::Block(Block::Code { text: html_text(node, depth) }),
            "hr" => Part::Block(Block::Rule),
            "blockquote" => Part::Block(Block::Quote { blocks: collect_blocks(self.html_children(node, depth)) }),
            "ol" | "ul" => Part::Block(Block::List {
                start: (tag == "ol").then(|| attr("start").and_then(|start| start.parse().ok()).unwrap_or(1)),
                items: node
                    .children
                    .borrow()
                    .iter()
                    .filter(|child| html_tag(child) == "li")
                    .map(|child| collect_blocks(self.html_children(child, depth + 1)))
                    .collect(),
            }),
            "table" => return self.html_table(node, depth),
            "img" => {
                let src = attr("src");
                let name = attr("data-linked-resource-default-alias").or_else(|| attr("alt")).filter(|name| !name.is_empty()).or_else(|| attr("title"));
                let id = attr("data-attachment-id").or_else(|| attr("data-linked-resource-id"));
                let file = self.file(id, src, name).unwrap_or_else(|| {
                    let url = src.and_then(|src| link(src, self.base.as_ref()));
                    fallback_file(
                        name.map(str::to_owned).or_else(|| url.as_ref().and_then(filename)).unwrap_or_else(|| "Image".into()),
                        link(self.issue_url, None),
                    )
                });
                Part::Block(Block::Image { file })
            }
            "a" => {
                let raw = attr("href").unwrap_or_default();
                let children = self.html_children(node, depth);
                if children.iter().any(|part| matches!(part, Part::Block(Block::Image { .. } | Block::Attachment { .. }))) {
                    return children;
                } else if let Some(file) = self.file(None, Some(raw), None) {
                    Part::Block(Block::Attachment { file })
                } else if let Some(url) = link(raw, self.base.as_ref()) {
                    return paragraphs_as_parts(children, |label| Span::Link { label, url: url.as_str().to_owned() });
                } else {
                    return children;
                }
            }
            "b" | "strong" => return paragraphs_as_parts(self.html_children(node, depth), |spans| Span::Strong { spans }),
            "i" | "em" => return paragraphs_as_parts(self.html_children(node, depth), |spans| Span::Emphasis { spans }),
            "code" | "tt" => Part::Span(Span::Code { text: html_text(node, depth) }),
            "br" => Part::Span(Span::Break),
            _ => return self.html_children(node, depth),
        };
        vec![part]
    }

    fn html_children(&mut self, node: &Handle, depth: usize) -> Vec<Part> {
        node.children.borrow().iter().flat_map(|child| self.html_parts(child, depth + 1)).collect()
    }

    fn html_table(&mut self, node: &Handle, depth: usize) -> Vec<Part> {
        let children = node.children.borrow();
        let mut header = false;
        let mut rows = Vec::new();
        let mut attachments = Vec::new();
        let mut row = |node: &Handle| {
            let children = node.children.borrow();
            let cells = children.iter().filter(|child| matches!(html_tag(child), "th" | "td"));
            if rows.is_empty() {
                header = cells.clone().any(|child| html_tag(child) == "th");
            }
            let values: Vec<_> = cells
                .map(|child| {
                    let parts = self.html_children(child, depth + 3);
                    for part in &parts {
                        if let Part::Block(block) = part {
                            append_attachments(block, &mut attachments);
                        }
                    }
                    cell(parts)
                })
                .collect();
            if !values.is_empty() {
                rows.push(values);
            }
        };
        for child in children.iter() {
            match html_tag(child) {
                "tr" => row(child),
                "thead" | "tbody" | "tfoot" => child.children.borrow().iter().filter(|child| html_tag(child) == "tr").for_each(&mut row),
                _ => {}
            }
        }
        let mut parts = vec![Part::Block(Block::Table { header, rows })];
        parts.extend(attachments);
        parts
    }
}

fn html_tag(node: &Handle) -> &str {
    match &node.data {
        NodeData::Element { name, .. } => name.local.as_ref(),
        _ => "",
    }
}

fn html_text(node: &Handle, depth: usize) -> String {
    if depth >= MAX_DEPTH {
        return String::new();
    }
    match &node.data {
        NodeData::Text { contents } => contents.borrow().to_string(),
        NodeData::Element { name, .. } if name.local.as_ref() == "br" => "\n".into(),
        _ => node.children.borrow().iter().map(|child| html_text(child, depth + 1)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jira_mentions_keep_rendered_names_and_hide_opaque_wiki_ids() {
        let mut jira = JiraDocument::new("https://acme.atlassian.net", "https://acme.atlassian.net/browse/A-1", &[]);
        let html = Some("<p>Ask <a class='user-hover'>@검토봇</a> and <span data-mention-id='opaque-id'>@알림봇(alert-bot)</span> today.</p>");
        let body = jira.body(html, "");
        let Block::Paragraph { spans } = &body.blocks[0] else { panic!("expected a comment paragraph") };
        let names: Vec<_> = spans
            .iter()
            .filter_map(|span| match span {
                Span::Mention { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["@검토봇", "@알림봇(alert-bot)"]);
        assert_eq!(body.plain_text(), "Ask @검토봇 and @알림봇(alert-bot) today.");
        let body = jira.body(None, "Ask [~accountid:opaque-id] about !capture.png|thumbnail! and [~accountid:123:a-b].");
        assert_eq!(body.plain_text(), "Ask @user about \n\n[Attachment: capture.png]\n\n and @user.");
    }

    #[test]
    fn jira_wiki_mentions_split_only_at_valid_mentions() {
        let plain = format!("검토 [~accountid:] [~accountid:invalid id] {} ", "]".repeat(10_000));
        let raw = format!("{plain}[~accountid:123:a-b]");
        let mut jira = JiraDocument::new("https://example.test", "https://example.test/browse/A-1", &[]);
        let body = jira.body(None, &raw);
        let [Block::Paragraph { spans }] = body.blocks.as_slice() else { panic!("expected one paragraph") };
        assert_eq!(spans.len(), 2, "plain text must not be split at ordinary closing brackets");
        assert!(matches!(&spans[..], [Span::Text { text }, Span::Mention { text: mention }] if text == &plain && mention == "@user"));
        assert_eq!(body.plain_text(), format!("{plain}@user"));
    }
}
