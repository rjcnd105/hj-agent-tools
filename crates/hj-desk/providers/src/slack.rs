//! Slack channel history, read for deploy-finished messages.

use crate::http::{Http, Method, Request, query};
use anyhow::{Result, bail};
use hj_desk_core::automation::Message;
use serde_json::Value;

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
