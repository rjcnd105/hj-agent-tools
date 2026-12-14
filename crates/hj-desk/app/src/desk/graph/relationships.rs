use super::*;

impl Entry {
    pub(super) fn new(commit: Commit, lanes: Arc<Lanes>) -> Self {
        // Bound repaint cost for octopus merges without allocating an index for common rows.
        let parent_order = (commit.parents.len() > 2).then(|| commit.parents.iter().enumerate().map(|(i, sha)| (sha.clone(), i + 1)).collect());
        Self { commit, lanes, parent_order, refs: CommitRefs::default() }
    }

    fn parent_number(&self, sha: &str) -> Option<usize> {
        match &self.parent_order {
            Some(order) => order.get(sha).copied(),
            None => self.commit.parents.iter().position(|parent| parent == sha).map(|ix| ix + 1),
        }
    }
}

impl History {
    pub(super) fn relationship(&self, entry: &Entry) -> Option<String> {
        let selected = self.rows.get(self.tip_row?)?;
        if entry.parent_number(&selected.commit.sha).is_some() {
            return Some("Child".into());
        }
        let ordinal = selected.parent_number(&entry.commit.sha)?;
        Some(if selected.commit.parents.len() > 1 { format!("Parent {ordinal}") } else { "Parent".into() })
    }
}

pub(super) fn tracking_key(branch: &git::Branch) -> (&str, &str, Option<&str>, u32, u32, bool) {
    (&branch.name, &branch.sha, branch.upstream.as_deref(), branch.ahead, branch.behind, branch.gone)
}

struct TrackingNote {
    badge: SharedString,
    detail: String,
}

impl TrackingNote {
    fn new(branch: &git::Branch) -> Option<Self> {
        let upstream = branch.upstream.as_deref()?;
        let (badge, detail) = match (branch.ahead, branch.behind) {
            _ if branch.gone => ("gone".into(), "Upstream missing".into()),
            (0, 0) => return None,
            (a, 0) => (format!("↑{a}"), format!("{a} ahead")),
            (0, b) => (format!("↓{b}"), format!("{b} behind")),
            (a, b) => (format!("↑{a} ↓{b}"), format!("{a} ahead, {b} behind")),
        };
        Some(Self { badge: badge.into(), detail: format!("{upstream} · {detail}") })
    }
}

impl CommitRefs {
    pub(super) fn inline_badge(&self, width: f32, scale: f32) -> bool {
        let Some(badge) = self.primary().and_then(CommitChip::badge) else { return false };
        // Leave room for the name, icons and +N. Narrow cells show counts beside the subject instead.
        let disclosure = self.stack().map_or(0., |items| 19. + 7. * (items.len() - 1).ilog10() as f32);
        width - REF_CELL_INSET >= scale * (60. + disclosure + 7. * badge.chars().count() as f32)
    }
}

impl CommitChip {
    pub(super) fn badge(&self) -> Option<&SharedString> {
        match self {
            Self::Ref { status, .. } => status.as_ref(),
            Self::DetachedHead => None,
        }
    }
}

pub(super) fn tracking_badge(text: &SharedString) -> impl IntoElement {
    div()
        .id("graph-tracking")
        .test_support()
        .role(Role::Label)
        .aria_label(text.clone())
        .flex_none()
        .text_size(ROW_META_FONT)
        .font_features(tabular_numbers())
        .child(text.clone())
}

fn graph_ref_name(raw: &str) -> Option<&str> {
    if raw == "HEAD" {
        return Some(raw);
    }
    raw.strip_prefix("refs/heads/")
        .or_else(|| raw.strip_prefix("tag: refs/tags/"))
        .or_else(|| raw.strip_prefix("refs/remotes/").filter(|name| name.split_once('/').is_some_and(|(_, branch)| branch != "HEAD")))
}

pub(super) fn install_commit_refs(rows: &mut [Entry], branches: &[git::Branch], repo: &str) -> BTreeSet<String> {
    let mut branch_refs = BTreeSet::new();
    let by_name: HashMap<_, _> = branches.iter().map(|b| ((b.name.as_str(), b.kind == RefKind::Local), b)).collect();
    // Git's %(HEAD) branch marker describes the same checkout as the graph
    // walk. The parsed log has already lost the distinction between “->” and “,”.
    let attached =
        branches.iter().find(|branch| branch.kind == RefKind::Local && branch.is_head).map(|branch| (&branch.sha, format!("refs/heads/{}", branch.name)));
    for row in rows {
        let commit = &row.commit;
        let head = commit.refs.iter().any(|r| r == "HEAD");
        let head_branch = attached.as_ref().filter(|(sha, name)| head && *sha == &commit.sha && commit.refs.contains(name)).map(|(_, name)| name.as_str());
        let mut seen = HashSet::new();
        let mut has_remotes = false;
        let mut visible = commit
            .refs
            .iter()
            .filter_map(|raw| {
                let name = graph_ref_name(raw)?;
                has_remotes |= raw.starts_with("refs/remotes/");
                (seen.insert(raw.as_str()) && !(raw == "HEAD" && head_branch.is_some())).then_some((raw.as_str(), name))
            })
            .collect::<Vec<_>>();
        let order = |raw: &str| match raw {
            "HEAD" => 0,
            _ if head_branch == Some(raw) => 0,
            _ if raw.starts_with("refs/heads/") => 1,
            _ if raw.starts_with("refs/remotes/") => 2,
            _ => 3,
        };
        // Keep the previously preferred first ref; sort only its siblings.
        if let Some((first, _)) = visible.iter().enumerate().min_by_key(|(_, (raw, _))| order(raw)) {
            visible[..=first].rotate_right(1);
            visible[1..].sort_unstable_by(|a, b| order(a.0).cmp(&order(b.0)).then_with(|| a.1.cmp(b.1)));
        }

        let items = (!visible.is_empty()).then(|| {
            // Locals sort before remotes. Keep every raw branch in the lane
            // index even when a preceding local has absorbed its remote row.
            let mut collapsed = HashSet::new();
            visible
                .into_iter()
                .filter_map(|(raw, name)| {
                    if raw == "HEAD" {
                        return Some(CommitChip::DetachedHead);
                    }
                    let (icon, visible, target, paired, status) = if raw.starts_with("tag: ") {
                        (IconName::Tag, name, Target::Tag { repo: repo.to_owned(), name: name.to_owned() }, None, None)
                    } else {
                        branch_refs.insert(raw.to_owned());
                        if collapsed.contains(raw) {
                            return None;
                        }
                        let (icon, visible, kind) = if raw.starts_with("refs/heads/") {
                            (IconName::Laptop, name, RefKind::Local)
                        } else {
                            let (remote, bare) = name.split_once('/').expect("graph_ref_name validated the remote name");
                            (REMOTE_ICON, bare, RefKind::Remote { remote: remote.to_owned() })
                        };
                        let branch = by_name.get(&(name, kind == RefKind::Local)).filter(|b| b.sha == commit.sha);
                        let upstream = branch.and_then(|b| b.upstream.clone());
                        let status = branch.filter(|_| kind == RefKind::Local).and_then(|b| TrackingNote::new(b));
                        // A same-name origin decoration is a shared tip, not proof of tracking.
                        // Never let it hide a different configured upstream.
                        let paired = if kind == RefKind::Local && has_remotes && status.is_none() {
                            let remote = upstream.clone().unwrap_or_else(|| format!("origin/{name}"));
                            seen.get(format!("refs/remotes/{remote}").as_str()).map(|&matched| {
                                collapsed.insert(matched);
                                (remote, upstream.is_some())
                            })
                        } else {
                            None
                        };
                        (
                            icon,
                            visible,
                            Target::Branch { repo: repo.to_owned(), name: name.to_owned(), kind, upstream, sha: commit.sha.clone() },
                            paired,
                            status,
                        )
                    };
                    let tracking = matches!(paired, Some((_, true)));
                    let label = match paired {
                        Some((remote, true)) => format!("{name} · {remote}").into(),
                        Some((remote, false)) => format!("{name} · Same tip as {remote}").into(),
                        None => status.as_ref().map_or_else(|| SharedString::from(name), |note| format!("{name} · {}", note.detail).into()),
                    };
                    Some(CommitChip::Ref {
                        id: format!("graph-ref-{name}").into(),
                        label,
                        status: status.map(|note| note.badge),
                        visible: visible.into(),
                        icon: if tracking { IconName::CloudCheck } else { icon },
                        head: head_branch == Some(raw),
                        target: Arc::new(target),
                    })
                })
                .collect::<Arc<[_]>>()
        });
        row.refs = CommitRefs { head, items, ..CommitRefs::default() };
    }
    branch_refs
}
