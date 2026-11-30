//! Requests a page sends about the user rather than for them: analytics, session replay, error
//! reports, ads. Telling them apart keeps a test's stop point, `at_most_once`, and stored bodies on
//! what the steps did. Replay never blocks them, since a page can depend on one.

use url::Url;

/// Collector hosts. A subdomain matches its parent.
const TRACKER_HOSTS: &[&str] = &[
    // Analytics and tag managers
    "google-analytics.com",
    "analytics.google.com",
    "googletagmanager.com",
    "segment.io",
    "segment.com",
    "amplitude.com",
    "mixpanel.com",
    "heapanalytics.com",
    "heap.io",
    "posthog.com",
    "plausible.io",
    "umami.is",
    "hackle.io",
    "analytics.naver.com",
    "wcs.naver.net",
    "analytics.tiktok.com",
    "airbridge.io",
    "appsflyer.com",
    "adjust.com",
    "branch.io",
    "braze.com",
    // Session replay and heatmaps
    "hotjar.com",
    "hotjar.io",
    "clarity.ms",
    "fullstory.com",
    "logrocket.io",
    "logrocket.com",
    "lr-ingest.io",
    "lr-ingest.com",
    "smartlook.com",
    "smartlook.cloud",
    "mouseflow.com",
    "contentsquare.net",
    "quantummetric.com",
    "openreplay.com",
    "beusable.net",
    // Error and performance monitoring
    "sentry.io",
    "datadoghq.com",
    "datadoghq.eu",
    "newrelic.com",
    "nr-data.net",
    "bugsnag.com",
    "rollbar.com",
    // Advertising
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "facebook.com",
    "facebook.net",
    "criteo.com",
    "criteo.net",
    "ads.linkedin.com",
    "bat.bing.com",
    "ct.pinterest.com",
    "tr.snapchat.com",
    // Chat widgets, which poll on their own
    "channel.io",
    "inside-graph.com",
    // Bot detection, which reports on its own timer
    "awswaf.com",
];

/// Collectors a site can run on its own domain, named by a host label or path segment such as
/// `openreplay.shop.test`, `sentry-tunnel`, or `matomo.php`.
const SELF_HOSTED: &[&str] = &[
    "openreplay",
    "sentry",
    "posthog",
    "matomo",
    "piwik",
    "rudderstack",
    "snowplow",
];

/// Collector endpoints a site can proxy under its own domain. `{}` stands for a numeric ID.
const COLLECTOR_PATHS: &[&str] = &[
    "/v1/web/i",        // OpenReplay batches
    "/api/{}/envelope", // Sentry
    "/api/{}/store",    // Sentry
    "/g/collect",       // Google Analytics 4
    "/j/collect",       // Universal Analytics
    "/i/v0/e",          // PostHog
    "/api/v2/rum",      // Datadog RUM
    "/jserrors/1",      // New Relic
    "/2/httpapi",       // Amplitude
    "/ccm/collect",     // Google tag
    "/rmkt/collect",    // Google Ads remarketing
    "/pagead/1p-user-list",
    "/pagead/1p-conversion",
    "/pagead/viewthroughconversion",
    "/measurement/conversion",
];

/// Request body keys only a collector sends, for one that posts to a host of the site's choosing,
/// such as the Meta Pixel through a Conversions API Gateway.
const BODY_MARKERS: &[&str] = &["\"fb.pixel_id\""];

/// Whether `url` goes to a collector, `initiator`, the script that sent it, comes from one, or
/// `body` carries a collector's payload.
pub fn is_tracker(url: &str, initiator: Option<&str>, body: Option<&str>) -> bool {
    is_collector(url, true)
        || initiator.is_some_and(|script| is_collector(script, false))
        || body.is_some_and(|text| BODY_MARKERS.iter().any(|m| text.contains(m)))
}

/// A script can come from a collector's host; only a request goes to its endpoint.
fn is_collector(raw: &str, endpoint: bool) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if TRACKER_HOSTS
        .iter()
        .any(|t| host == *t || host.ends_with(&format!(".{t}")))
    {
        return true;
    }
    let segments: Vec<String> = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let named = |word: &&str| {
        let names = |part: &str| {
            part.strip_prefix(*word)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_', '.']))
        };
        host.split('.').any(names) || segments.iter().any(|s| names(s))
    };
    SELF_HOSTED.iter().any(named)
        || endpoint && COLLECTOR_PATHS.iter().any(|p| has_path(&segments, p))
        || endpoint && is_sentry_tunnel(&url, &segments)
}

/// `@sentry/nextjs` tunnels events through `tunnelRoute`, `/monitoring` by default, naming the
/// organization and project in the query.
fn is_sentry_tunnel(url: &Url, segments: &[String]) -> bool {
    let has = |key: &str| url.query_pairs().any(|(k, _)| k == key);
    segments.last().is_some_and(|s| s == "monitoring") && has("o") && has("p")
}

fn has_path(segments: &[String], pattern: &str) -> bool {
    let wanted: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    segments.windows(wanted.len()).any(|window| {
        window.iter().zip(&wanted).all(|(segment, want)| {
            segment == want
                || *want == "{}"
                    && !segment.is_empty()
                    && segment.bytes().all(|b| b.is_ascii_digit())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collectors_are_found_by_host_name_and_path() {
        for url in [
            "https://www.google-analytics.com/g/collect?v=2",
            "https://o1.ingest.sentry.io/api/4/envelope/",
            "https://openreplay.innergm.com/ingest/v1/web/i?batch=3",
            "https://shop.test/api/sentry-tunnel",
            "https://shop.test/ingest/v1/web/i",
            "https://shop.test/api/12345/envelope/",
            "https://shop.test/matomo.php?idsite=1",
            "https://region1.google-analytics.com/g/collect",
            "https://shop.test/kr/monitoring?o=4504&p=4507&r=us",
            "https://www.google.com/ccm/collect?en=page_view",
            "https://www.google.com/rmkt/collect/1234/?random=1",
            "https://asia2-live.inside-graph.com/page?acc=1",
            "https://29.edge.sdk.awswaf.com/29/53/telemetry?region=us",
        ] {
            assert!(is_tracker(url, None, None), "{url}");
        }
    }

    #[test]
    fn site_requests_are_not_collectors() {
        for url in [
            "https://shop.test/api/orders",
            "https://shop.test/api/payments/confirm",
            "https://shop.test/api/event/42/tickets",
            "https://shop.test/api/v1/web/items",
            "https://shop.test/collect/points",
            "https://notfacebook.com/api",
            "https://shop.test/api/abc/envelope",
            "https://sentryhome.test/api/alarms",
            "https://shop.test/recipes/umami-burger",
            "https://shop.test/admin/monitoring",
            "https://www.google.com/search?q=collect",
        ] {
            assert!(!is_tracker(url, None, None), "{url}");
        }
    }

    #[test]
    fn a_collectors_script_marks_what_it_sends_but_not_by_path() {
        let api = "https://shop.test/api/cart";
        assert!(is_tracker(
            api,
            Some("https://static.hotjar.com/c/hotjar-1.js"),
            None
        ));
        assert!(is_tracker(
            api,
            Some("https://cdn.shop.test/openreplay/tracker.js"),
            None
        ));
        assert!(!is_tracker(
            api,
            Some("https://shop.test/g/collect.js"),
            None
        ));
        assert!(!is_tracker(api, Some("https://shop.test/app.js"), None));
    }

    #[test]
    fn a_pixel_payload_marks_its_request_on_any_host() {
        let gateway = "https://9g-ac6a.ecs.us-east-1.on.aws/events?cee=1";
        let pixel = r#"{"event_name":"PageView","fb.pixel_id":"123","fb.fbp":"fb.1"}"#;
        assert!(is_tracker(gateway, None, Some(pixel)));
        assert!(!is_tracker(
            gateway,
            None,
            Some(r#"{"event_name":"PageView"}"#)
        ));
    }
}
