//! Read-only Slack Web API for deploy-channel history and Summary.

use crate::http::{Http, Method, Request, query};
use anyhow::{Result, bail};
use hj_desk_core::automation::Message;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use url::Url;

const SEARCH_CAP: usize = 20;
const DM_LIST_CAP: usize = 20;
const DM_CHANNEL_CAP: usize = 8;
const DM_HISTORY_CAP: usize = 5;
const USER_LOOKUP_CAP: usize = 8;

#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub user_id: String,
    pub user: String,
    pub team: String,
    pub url: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SummaryMessage {
    pub channel_id: String,
    pub ts: String,
    pub at: i64,
    pub conversation: String,
    pub author: String,
    pub text: String,
    pub url: String,
}

#[derive(Default)]
pub struct SummaryBatch {
    pub messages: Vec<SummaryMessage>,
    pub notes: BTreeSet<SummaryNote>,
}

/// Position of the next history read in a one-page-per-refresh scan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DmCursor {
    page: Option<String>,
    offset: usize,
}

impl DmCursor {
    pub fn is_start(&self) -> bool {
        self.page.is_none() && self.offset == 0
    }
}

#[derive(Default)]
pub struct DmPage {
    pub batch: SummaryBatch,
    pub next: DmCursor,
    /// Includes channels whose histories were skipped because of the budget.
    pub listed_channels: BTreeSet<String>,
    /// The scan reached the end of the listing without restarting.
    pub list_complete: bool,
    /// Histories actually refreshed or reported inaccessible.
    pub replaced_channels: BTreeSet<String>,
    pub access_denied: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SummaryNote {
    UserTokenRequired,
    Unavailable(&'static str),
}

impl fmt::Display for SummaryNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UserTokenRequired => {
                f.write_str("Slack mentions and DMs need a User Token (xoxp-) with search:read, im:read, im:history, mpim:read, mpim:history and users:read.")
            }
            Self::Unavailable(method) => write!(f, "Slack {method} could not be refreshed."),
        }
    }
}

fn get(http: &dyn Http, token: &str, method: &str, parameters: &str) -> Result<Value> {
    let url = format!("https://slack.com/api/{method}{parameters}");
    // Do not bring remote error bodies or URLs with identifiers into Summary notes.
    http.send(&Request::new(Method::Get, url).header("Authorization", format!("Bearer {token}")))
        .map_err(|_| anyhow::anyhow!("Slack {method} could not be refreshed."))
}

fn note(page: &Value, method: &'static str) -> Option<SummaryNote> {
    if page["ok"].as_bool() == Some(true) {
        None
    } else if matches!(page["error"].as_str(), Some("missing_scope" | "not_allowed_token_type")) {
        Some(SummaryNote::UserTokenRequired)
    } else {
        Some(SummaryNote::Unavailable(method))
    }
}

pub fn identity(http: &dyn Http, token: &str) -> Result<Identity> {
    let page = get(http, token, "auth.test", "")?;
    if page["ok"].as_bool() != Some(true) {
        bail!("Slack could not verify the connection. Check the token in Settings.");
    }
    let (Some(user_id), Some(workspace_url)) = (text(&page["user_id"]), text(&page["url"]).filter(|url| slack_url(url))) else {
        bail!("Slack did not return the connected user or workspace.");
    };
    Ok(Identity {
        user_id: user_id.into(),
        user: text(&page["user"]).unwrap_or_default().into(),
        team: text(&page["team"]).unwrap_or_default().into(),
        url: workspace_url.into(),
    })
}

pub fn recent_mentions(http: &dyn Http, token: &str, user_id: &str, since_epoch: i64, limit: usize) -> Result<SummaryBatch> {
    let mut batch = SummaryBatch::default();
    let limit = limit.min(SEARCH_CAP);
    if limit == 0 {
        return Ok(batch);
    }
    let parameters = format!("?query={}&sort=timestamp&sort_dir=desc&count={SEARCH_CAP}", query(&format!("<@{user_id}>")));
    let page = get(http, token, "search.messages", &parameters)?;
    if let Some(note) = note(&page, "mentions") {
        batch.notes.insert(note);
        return Ok(batch);
    }
    batch.messages = array(&page["messages"]["matches"])
        .iter()
        .take(SEARCH_CAP)
        .filter_map(|row| {
            let channel = &row["channel"];
            let channel_id = text(&channel["id"])?;
            let conversation = if channel["is_mpim"].as_bool() == Some(true) {
                "Group DM".into()
            } else if channel["is_im"].as_bool() == Some(true) || channel_id.starts_with('D') {
                "Direct message".into()
            } else {
                text(&channel["name"]).map_or_else(|| "Channel".into(), |channel| format!("#{channel}"))
            };
            message(row, channel_id, conversation, user_id, since_epoch, "")
        })
        .take(limit)
        .collect();
    Ok(batch)
}

pub fn recent_dms(http: &dyn Http, token: &str, user_id: &str, workspace_url: &str, since_epoch: i64, limit: usize, cursor: &DmCursor) -> Result<DmPage> {
    let mut result = DmPage { next: cursor.clone(), ..DmPage::default() };
    if limit == 0 {
        return Ok(result);
    }
    let mut parameters = format!("?types=im,mpim&exclude_archived=true&limit={DM_LIST_CAP}");
    if let Some(page) = &cursor.page {
        parameters.push_str(&format!("&cursor={}", query(page)));
    }
    let list = get(http, token, "conversations.list", &parameters)?;
    if let Some(note) = note(&list, "DM list") {
        result.batch.notes.insert(note);
        result.access_denied = note == SummaryNote::UserTokenRequired || list["error"] == "invalid_auth";
        if result.access_denied || list["error"] == "invalid_cursor" {
            result.next = DmCursor::default();
        }
        return Ok(result);
    }
    let Some(channels) = list["channels"].as_array().filter(|channels| channels.len() <= DM_LIST_CAP) else {
        result.batch.notes.insert(SummaryNote::Unavailable("DM list"));
        return Ok(result);
    };
    result.listed_channels = channels
        .iter()
        .filter(|channel| channel["is_archived"].as_bool() != Some(true))
        .filter_map(|channel| text(&channel["id"]).map(str::to_owned))
        .collect();
    let mut messages = Vec::new();
    let mut inspected = BTreeSet::new();
    let mut history_calls = 0;
    let mut missing_scope = [false; 2]; // IM and MPIM use distinct history scopes.
    let mut offset = cursor.offset;
    for channel in channels.iter().skip(cursor.offset) {
        if history_calls == DM_CHANNEL_CAP {
            break;
        }
        offset += 1;
        let Some(id) = text(&channel["id"]) else { continue };
        let is_group = channel["is_mpim"].as_bool() == Some(true);
        let is_dm = channel["is_im"].as_bool() == Some(true) || id.starts_with('D');
        if (!is_dm && !is_group) || channel["is_archived"].as_bool() == Some(true) || !inspected.insert(id) {
            continue;
        }
        let scope_missing = &mut missing_scope[usize::from(is_group)];
        if *scope_missing {
            result.replaced_channels.insert(id.to_owned());
            continue;
        }
        let parameters = format!("?channel={}&oldest={since_epoch}&limit={DM_HISTORY_CAP}", query(id));
        history_calls += 1;
        let Ok(page) = get(http, token, "conversations.history", &parameters) else {
            result.batch.notes.insert(SummaryNote::Unavailable("DM history"));
            // Retry a failed history on the next refresh, including after a rate limit.
            offset -= 1;
            break;
        };
        if let Some(problem) = note(&page, "DM history") {
            result.batch.notes.insert(problem);
            match page["error"].as_str() {
                Some("not_allowed_token_type" | "invalid_auth") => {
                    result.access_denied = true;
                    result.next = DmCursor::default();
                    return Ok(result);
                }
                Some("missing_scope") => *scope_missing = true,
                Some("channel_not_found" | "not_in_channel") => {}
                _ => {
                    offset -= 1;
                    break;
                }
            }
            result.replaced_channels.insert(id.to_owned());
            continue;
        }
        result.replaced_channels.insert(id.to_owned());
        let (title, peer) = if is_group { (text(&channel["topic"]["value"]).unwrap_or("Group DM"), None) } else { ("DM", text(&channel["user"])) };
        for row in array(&page["messages"]).iter().take(DM_HISTORY_CAP) {
            let sender = text(&row["user"]);
            if sender == Some(user_id) || text(&row["text"]).is_none() {
                continue;
            }
            if let Some(entry) = message(row, id, title.into(), user_id, since_epoch, workspace_url) {
                messages.push((entry, sender.map(str::to_owned), peer));
            }
        }
    }
    result.next = if offset < channels.len() {
        DmCursor { page: cursor.page.clone(), offset }
    } else {
        match text(&list["response_metadata"]["next_cursor"]) {
            None => {
                result.list_complete = true;
                DmCursor::default()
            }
            Some(next) if Some(next) == cursor.page.as_deref() => {
                result.batch.notes.insert(SummaryNote::Unavailable("DM list"));
                DmCursor::default()
            }
            Some(next) => DmCursor { page: Some(next.to_owned()), offset: 0 },
        }
    };
    messages.sort_unstable_by(|(a, _, _), (b, _, _)| (b.at, &b.ts, &b.channel_id).cmp(&(a.at, &a.ts, &a.channel_id)));
    let mut names = BTreeMap::new();
    let mut stop_lookups = false;
    for (mut message, sender, peer) in messages.into_iter().take(limit) {
        let sender = sender.as_deref();
        for user in [sender, peer].into_iter().flatten() {
            if names.len() >= USER_LOOKUP_CAP || stop_lookups || names.contains_key(user) {
                continue;
            }
            let lookup = get(http, token, "users.info", &format!("?user={}", query(user)));
            match lookup {
                Ok(page) if page["ok"].as_bool() == Some(true) => {
                    let user_info = &page["user"];
                    let name = text(&user_info["profile"]["display_name"]).or_else(|| text(&user_info["real_name"])).or_else(|| text(&user_info["name"]));
                    names.insert(user.to_owned(), name.unwrap_or(user).to_owned());
                }
                Ok(page) if page["error"] == "user_not_found" => {
                    names.insert(user.to_owned(), user.to_owned());
                }
                lookup => {
                    let problem = lookup.ok().and_then(|page| note(&page, "display names")).unwrap_or(SummaryNote::Unavailable("display names"));
                    result.batch.notes.insert(problem);
                    stop_lookups = true;
                }
            }
        }
        if let Some(name) = sender.and_then(|user| names.get(user)) {
            message.author.clone_from(name);
        }
        if let Some(name) = peer.and_then(|user| names.get(user)) {
            message.conversation = format!("DM with {name}");
        }
        result.batch.messages.push(message);
    }
    Ok(result)
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.trim().is_empty())
}

fn message(row: &Value, channel_id: &str, conversation: String, user_id: &str, since_epoch: i64, workspace_url: &str) -> Option<SummaryMessage> {
    let ts = text(&row["ts"])?;
    let (seconds, fraction) = ts.split_once('.')?;
    if fraction.len() != 6 || !fraction.bytes().all(|digit| digit.is_ascii_digit()) || !seconds.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let at = seconds.parse().ok()?;
    if at < since_epoch || !channel_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    Some(SummaryMessage {
        channel_id: channel_id.into(),
        ts: ts.into(),
        at,
        conversation,
        author: text(&row["username"]).or_else(|| text(&row["user"])).unwrap_or("Slack").into(),
        text: text(&row["text"]).unwrap_or_default().replace(&format!("<@{user_id}>"), "@you").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"),
        url: text(&row["permalink"]).filter(|url| slack_url(url)).map_or_else(|| permalink(workspace_url, channel_id, ts), str::to_owned),
    })
}

fn slack_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(|host| host == "slack.com" || host.ends_with(".slack.com"))
    })
}

pub fn permalink(workspace_url: &str, channel_id: &str, ts: &str) -> String {
    if !slack_url(workspace_url) {
        return String::new();
    }
    format!("{}/archives/{channel_id}/p{}", workspace_url.trim_end_matches('/'), ts.replace('.', ""))
}

/// Up to 100 messages of `channel` newer than `oldest` (a Slack `ts`), oldest first.
pub fn history(http: &dyn Http, token: &str, channel: &str, oldest: Option<&str>) -> Result<Vec<Message>> {
    let mut url = format!("https://slack.com/api/conversations.history?channel={}&limit=100", query(channel));
    if let Some(oldest) = oldest {
        url.push_str(&format!("&oldest={}", query(oldest)));
    }
    let request = Request::new(Method::Get, url).header("Authorization", format!("Bearer {token}"));
    parse_history(&http.send(&request)?)
}

/// Who a token signs in as, `name in workspace`. This is the check a new token must pass before it is kept.
pub fn whoami(http: &dyn Http, token: &str) -> Result<String> {
    let page = http.send(&Request::new(Method::Get, "https://slack.com/api/auth.test").header("Authorization", format!("Bearer {token}")))?;
    if page["ok"].as_bool() != Some(true) {
        bail!("Slack refused the token: {}", page["error"].as_str().unwrap_or("no error code"));
    }
    Ok(format!("{} in {}", page["user"].as_str().unwrap_or("someone"), page["team"].as_str().unwrap_or("a workspace")))
}

pub fn parse_history(page: &Value) -> Result<Vec<Message>> {
    // Slack answers 200 even on failure and names the reason in `error`.
    if page["ok"].as_bool() != Some(true) {
        bail!("Slack conversations.history failed: {}", page["error"].as_str().unwrap_or("no error code"));
    }
    let mut messages: Vec<Message> = page["messages"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let ts = m["ts"].as_str()?;
            let at = ts.split('.').next()?.parse().ok()?;
            let mut text = m["text"].as_str().unwrap_or_default().to_owned();
            // A deploy bot often leaves `text` empty and writes in attachments or blocks.
            for part in ["attachments", "blocks"] {
                written(&m[part], &mut text);
            }
            Some(Message { id: ts.to_owned(), text, at })
        })
        .collect();
    // Slack lists newest first; the deploy rules read in time order.
    // `ts` always has six fraction digits, so (seconds, ts) sorts by time.
    messages.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    Ok(messages)
}

/// Appends every piece of text a person would read in an attachment or block
/// tree, one per line.
fn written(value: &Value, text: &mut String) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| written(item, text)),
        Value::Object(fields) => {
            for (name, field) in fields {
                match field.as_str() {
                    Some(line) if matches!(name.as_str(), "text" | "title" | "pretext" | "fallback" | "value") && !line.is_empty() => {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(line);
                    }
                    _ => written(field, text),
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::Fake;
    use serde_json::json;

    fn sample() -> Value {
        json!({
            "ok": true,
            "messages": [
                { "type": "message", "user": "U1", "text": "dev 배포 완료 :rocket:", "ts": "1796001700.000300" },
                { "type": "message", "subtype": "bot_message", "bot_id": "B1", "text": "deploy started", "ts": "1796001630.000200" }
            ],
            "has_more": false,
            "pin_count": 0,
            "response_metadata": { "next_cursor": "" }
        })
    }

    #[test]
    fn reads_identity_and_searches_for_me_in_the_requested_window() {
        let fake = Fake::new([
            json!({"ok":true,"user_id":"U1","user":"reader","team":"Example","url":"https://example.slack.com/"}),
            json!({"ok":true,"messages":{"matches":[
                {"ts":"1800000100.000001","channel":{"id":"C1","name":"updates"},"user":"U2","username":"sender","text":"<@U1> next step?","permalink":"https://example.slack.com/archives/C1/p1800000100000001"},
                {"ts":"1799999999.000002","channel":{"id":"C1","name":"updates"},"text":"out of range"}
            ]}}),
        ]);
        let me = identity(&fake, "xoxp-fixture").unwrap();
        assert_eq!((&*me.user_id, &*me.user, &*me.team, &*me.url), ("U1", "reader", "Example", "https://example.slack.com/"));
        let batch = recent_mentions(&fake, "xoxp-fixture", &me.user_id, 1_800_000_000, 20).unwrap();
        assert_eq!(batch.messages.len(), 1);
        assert!(batch.notes.is_empty());
        assert_eq!(batch.messages[0].conversation, "#updates");
        assert_eq!(batch.messages[0].text, "@you next step?");
        assert_eq!(batch.messages[0].url, "https://example.slack.com/archives/C1/p1800000100000001");
        assert_eq!(fake.calls()[0], (Method::Get, "https://slack.com/api/auth.test".into(), None));
        assert_eq!(
            fake.calls()[1],
            (Method::Get, "https://slack.com/api/search.messages?query=%3C%40U1%3E&sort=timestamp&sort_dir=desc&count=20".into(), None)
        );
        assert_eq!(fake.header(1, "Authorization").as_deref(), Some("Bearer xoxp-fixture"));
    }

    #[test]
    fn a_bot_or_missing_scope_has_a_structured_user_token_note() {
        for error in ["not_allowed_token_type", "missing_scope"] {
            let fake = Fake::new([json!({"ok":false,"error":error})]);
            let batch = recent_mentions(&fake, "xoxb-fixture", "U1", 0, 20).unwrap();
            assert!(batch.messages.is_empty());
            assert_eq!(batch.notes, BTreeSet::from([SummaryNote::UserTokenRequired]));
            assert!(SummaryNote::UserTokenRequired.to_string().contains("xoxp-"));
        }
    }

    #[test]
    fn direct_messages_are_bounded_and_names_are_looked_up_once() {
        let channels: Vec<_> = (0..10)
            .map(|ix| {
                if ix == 1 {
                    json!({"id":format!("D{ix}"),"is_mpim":true,"name":"mpdm--group--1"})
                } else {
                    json!({"id":format!("D{ix}"),"is_im":true,"user":"U2"})
                }
            })
            .collect();
        let page = json!({"ok":true,"messages":[
            {"user":"U1","text":"my own message","ts":"1800000101.000003"},
            {"user":"U2","text":"recent incoming message","ts":"1800000100.000002"},
            {"user":"U2","text":"older than requested","ts":"1799999999.000001"}
        ]});
        let mut responses = vec![json!({"ok":true,"channels":channels})];
        responses.extend(std::iter::repeat_n(page, 8));
        responses.push(json!({"ok":true,"user":{"real_name":"Fixture Sender","profile":{"display_name":"Sender"}}}));
        let fake = Fake::new(responses);
        let page = recent_dms(&fake, "xoxp-fixture", "U1", "https://example.slack.com/", 1_800_000_000, 20, &DmCursor::default()).unwrap();
        assert_eq!(page.replaced_channels.len(), 8);
        assert_eq!(page.next, DmCursor { page: None, offset: 8 });
        let batch = page.batch;
        assert!(batch.notes.is_empty());
        assert_eq!(batch.messages.len(), 8);
        assert!(batch.messages.iter().all(|message| message.author == "Sender" && message.text == "recent incoming message"));
        assert!(batch.messages.iter().any(|message| message.conversation == "Group DM"));
        assert!(batch.messages.iter().any(|message| message.url == "https://example.slack.com/archives/D0/p1800000100000002"));
        let calls = fake.calls();
        assert_eq!(calls.len(), 10);
        assert_eq!(calls[0], (Method::Get, "https://slack.com/api/conversations.list?types=im,mpim&exclude_archived=true&limit=20".into(), None));
        for (ix, call) in calls[1..9].iter().enumerate() {
            assert_eq!(*call, (Method::Get, format!("https://slack.com/api/conversations.history?channel=D{ix}&oldest=1800000000&limit=5"), None));
        }
        assert_eq!(calls[9], (Method::Get, "https://slack.com/api/users.info?user=U2".into(), None));
    }

    #[test]
    fn missing_history_scope_skips_only_that_dm_type_for_this_refresh() {
        for is_group in [false, true] {
            let channel = |ix, is_group: bool| json!({"id":format!("D{ix}"),"is_im":!is_group,"is_mpim":is_group});
            let channels: Vec<_> = (0..8).map(|ix| channel(ix, is_group)).chain([channel(8, !is_group)]).collect();
            let fake = Fake::new([
                json!({"ok":true,"channels":channels}),
                json!({"ok":false,"error":"missing_scope"}),
                json!({"ok":true,"messages":[{"text":"Still readable","ts":"1800000100.000002"}]}),
            ]);
            let page = recent_dms(&fake, "xoxp-fixture", "U1", "https://example.slack.com/", 0, 20, &DmCursor::default()).unwrap();
            let calls = fake.calls();
            assert_eq!(calls.len(), 3, "one list, one denial, one readable history");
            assert!(calls[1].1.contains("?channel=D0&"));
            assert!(calls[2].1.contains("?channel=D8&"));
            assert_eq!(page.batch.messages[0].channel_id, "D8");
            assert_eq!(page.batch.notes, BTreeSet::from([SummaryNote::UserTokenRequired]));
            assert!(page.next.is_start());
            assert!(page.list_complete);
            assert_eq!(page.replaced_channels.len(), 9);
            assert!(!page.access_denied);
        }
    }

    #[test]
    fn rejected_token_stops_dm_history_requests() {
        let fake = Fake::new([
            json!({"ok":true,"channels":[{"id":"D0","is_im":true},{"id":"D1","is_mpim":true}]}),
            json!({"ok":false,"error":"not_allowed_token_type"}),
        ]);
        let page = recent_dms(&fake, "xoxp-fixture", "U1", "https://example.slack.com/", 0, 20, &DmCursor::default()).unwrap();
        assert_eq!(fake.calls().len(), 2, "one list, one rejected history");
        assert!(page.access_denied);
        assert!(page.batch.messages.is_empty());
        assert_eq!(page.batch.notes, BTreeSet::from([SummaryNote::UserTokenRequired]));
    }

    #[test]
    fn expired_dm_cursor_restarts_without_invalidating_other_histories() {
        let fake = Fake::new([json!({"ok":false,"error":"invalid_cursor"})]);
        let cursor = DmCursor { page: Some("expired+/=".into()), offset: 8 };
        let page = recent_dms(&fake, "xoxp-fixture", "U1", "https://example.slack.com/", 0, 20, &cursor).unwrap();
        assert_eq!(page.next, DmCursor::default());
        assert!(!page.access_denied);
        assert!(!page.list_complete);
        assert!(page.replaced_channels.is_empty());
        assert!(fake.calls()[0].1.ends_with("&cursor=expired%2B%2F%3D"));
    }

    #[test]
    fn parses_oldest_first() {
        let messages = parse_history(&sample()).unwrap();
        assert_eq!(
            messages,
            [
                Message { id: "1796001630.000200".into(), text: "deploy started".into(), at: 1_796_001_630 },
                Message { id: "1796001700.000300".into(), text: "dev 배포 완료 :rocket:".into(), at: 1_796_001_700 },
            ]
        );
    }

    #[test]
    fn reads_what_a_bot_wrote_in_attachments_and_blocks() {
        let page = json!({ "ok": true, "messages": [
            { "ts": "1796001700.000300", "text": "", "bot_id": "B1", "attachments": [{ "color": "good", "title": "shop #214", "text": "Deploy finished: dev", "fields": [{ "title": "Branch", "value": "dev" }] }] },
            { "ts": "1796001800.000300", "text": "pipeline", "blocks": [{ "type": "section", "text": { "type": "mrkdwn", "text": "*Deploy finished* for dev" } }] }
        ] });
        let texts: Vec<String> = parse_history(&page).unwrap().into_iter().map(|message| message.text).collect();
        // The order of the pieces follows the JSON keys, so only their presence is promised.
        for piece in ["Deploy finished: dev", "shop #214", "Branch", "dev"] {
            assert!(texts[0].lines().any(|line| line == piece), "{piece} is missing from {:?}", texts[0]);
        }
        assert_eq!(texts[1], "pipeline\n*Deploy finished* for dev");
    }

    #[test]
    fn not_ok_names_the_error_code() {
        // The body Slack really returns without a token.
        let err = parse_history(&json!({ "ok": false, "error": "not_authed" })).unwrap_err();
        assert_eq!(err.to_string(), "Slack conversations.history failed: not_authed");
    }

    #[test]
    fn sends_a_bearer_get_with_channel_limit_and_oldest() {
        let fake = Fake::new([sample()]);
        history(&fake, "xoxb-1", "C0123ABCD", Some("1796001000.000100")).unwrap();
        let calls = fake.calls();
        assert_eq!(
            (calls[0].0, calls[0].1.as_str(), calls[0].2.clone()),
            (Method::Get, "https://slack.com/api/conversations.history?channel=C0123ABCD&limit=100&oldest=1796001000.000100", None)
        );
        assert_eq!(fake.header(0, "Authorization").as_deref(), Some("Bearer xoxb-1"));
    }
}
