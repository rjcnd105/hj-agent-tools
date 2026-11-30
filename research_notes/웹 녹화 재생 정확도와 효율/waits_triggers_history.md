# Replay synchronization (wait conditions, triggers) and history navigation (back/forward) for web record-and-replay

Scope note: researched 2026-11-30. "Source-derived" means I read the current `main` source of Chromium, DevTools frontend or Playwright myself (not docs). Paths are given so the claim can be re-checked. Context: ego-recorder (Chrome MV3 extension + Rust CLI). It records `chrome.webNavigation.onCommitted` (transitionType only) and `onHistoryStateUpdated`, plus network timing. Replay currently sleeps each step's recorded gap divided by `--speed`. A navigation that no step explains becomes `goto (follows)` (wait 3 s, then load the URL).

## 1. How Ringer infers triggers, its reported numbers, and follow-ups

### Takeaway
Ringer (OOPSLA 2016) replaces recorded delays with inferred triggers: server responses (host + path + GET/POST + constant URL params, plus an `isAfter` order) that preceded an action in every successful training replay, with a timeout as a safety net. That gave about 2.6x speedup over user timing (no-wait ceiling 3.6x, but less reliable on the 10 of 21 benchmarks that need synchronization), and later DOM-diff or rendering-state "desired state" waits beat fixed sleeps by wide margins.

### Cited Findings
- **Script form.** A Ringer program is a sequence of `waituntil triggers t1..tn are satisfied: dispatch action a on element e`. Ringer waits until all triggers are satisfied, then until the target node can be found, then dispatches the DOM event — [Ringer, OOPSLA'16 §3](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf) ([DOI](https://www.doi.org/10.1145/2983990.2984020)).
- **Why fixed delays fail.** "The simplest triggers wait a fixed amount of time, but this approach makes scripts slow and susceptible to network delays." — [Ringer §4.1](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Why responses, not DOM cues.** On the Amazon example page (>4,000 nodes), more than 600 DOM changes follow the click, "only a few of which are associated with page readiness". The same page has only 35 server responses, so Ringer uses "server responses as triggers to approximate visual cues" — [Ringer §3.1, §4.1](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Training replays.** Ringer replays the script automatically ("naive replays" that mimic the user's timing) until it has seen at least two successful executions. A user-selected invariant text decides success — [Ringer §4.2](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Key insight.** "if an action a depends on a response r, then r must appear before a in all successful traces." "The only proof that no dependency between an action and a response is a successful run in which the action precedes the response. Therefore, we conservatively assign a maximal set of trigger expressions." — [Ringer §4.3](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Algorithm (ADDTRIGGERS, Fig. 4).** For each action, take the responses before it in each run and remove responses already used as triggers for earlier actions. Then INFERTRIGGERS keeps every (hostname, path, type) tuple that appears in all runs. The trigger includes "all parameters that the URLs have in common" — [Ringer §4.3–4.4](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Grammar (Fig. 5).** `trigger := host && path && type (&& params)* (&& order)?`, where `type == (GET | POST)` and `order := isAfter(id)`. Example: `hostname=='amazon.com' && path=='ajaxv2' && params.id=='bar'`; the varying `rid` param is dropped. `isAfter` "ensures that a single response does not satisfy more than one trigger expression." — [Ringer §4.2, §4.4](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Assumptions (§4.5).** (1) "Slow is safe". (2) "Arbitrary waits are rare"; `setTimeout`-style waits cannot be handled. (3) The correctness criterion must have no false positives. (4) Enough traces can be collected. Overfit triggers are handled "by adding a timeout, so that replay eventually continues even if no server response matches" — [Ringer §4.5](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Stated limits.** Interactions needing precise absolute timing fail (e.g., Google Maps inertia uses the time between mouse moves). Client-side delays ("animations, timeouts, or the use of browser-local storage") are not inferred, because they do not come from server requests — [Ringer §7](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Implementation.** "Ringer uses the Chrome webRequest API to receive notifications of all requests to the server as well as all server responses." "Ringer does not control when the browser sends or receives a request. Instead, during replay, Ringer delays dispatching events" — [Ringer §7](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Trigger evaluation (§8.3).** Four configurations, each run 10 times:
  - user-timing
  - no-wait (pauses only until the target node exists)
  - 2run-trigger
  - 3run-trigger

  "the 3run-trigger versions of each benchmark had an average speedup of 2.6x while the no-wait version had an average speedup of 3.6x." Per benchmark:
  - 9 of 21 benchmarks needed no triggers; no-wait succeeded at least 90% of the time, because "often waiting for the target node to appear is sufficient".
  - 10 of 21 needed triggers. For these, triggers were faster than user timing and more successful than no-wait.
  - 2 benchmarks did worse with triggers (<90% success, cause undiagnosed).

  The abstract says "on average more than 2.5x faster than the user's demonstration." — [Ringer §8.3, abstract](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **Failure modes without synchronization.**
  - paypal: a premature click misidentified an element and navigated to the wrong page.
  - yelp: a filter was clicked "while a previous filter was being applied", so the page ignored it.
  - target: the page froze after a click, "most likely due to a partially loaded JavaScript program".

  — [Ringer §8.3](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **End-to-end results.** Ringer replayed 25 of 34 benchmarks (74%) vs CoScripter's 6 (18%). One CoScripter failure "did not wait for a page to fully load." — [Ringer §8.1](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **WebRR (ESEC/FSE 2020 industry).** It adds a "self-replay mechanism in the recording phase". Each captured event is checked online, and multiple locators are generated automatically. The listing does not describe its wait strategy — [WebRR FSE'20 listing](https://2020.esec-fse.org/details/esecfse-2020-industry-papers/24/WebRR-Self-Replay-Enhanced-Robust-Record-Replay-for-Web-Application-Testing). An unrelated forensic WEBRR exists at USENIX Security 2024 — [USENIX](https://www.usenix.org/conference/usenixsecurity24/presentation/allen)
- **Zhang et al., ASE 2024 (industrial web app).** Method:
  - It captures the DOM at each desired point and diffs the DOMs of consecutive actions offline. It focuses on added elements and changed text, and filters trivial differences.
  - Generated tests wait until the expected diff signature is observed.

  Results on 26 tests:
  - Completion: No wait 0% (0/26), Selenium explicit wait 0% (0/26), Sleep 5s 3.85% (1/26), Sleep 10s 19.23% (5/26), the DOM-diff approach 92.31% (24/26).
  - Sleep 10s needed 42.12%–75.06% more time on the completed tests.
  - The approach's own overhead was 12.67%–38.67% of each test case's total execution time (average 20.13%), or 3.16 s per SWRA on average.

  — [Zhang, Liao, Ding, Shang et al., ASE'24](https://ece.uwaterloo.ca/~wshang/pubs/Haonan-ASE-2024.pdf)
- **WeReplay (WeChat, Android; arXiv 2308.06657).**
  - The problem: recorded inter-event delays (SARA) "can lead to events executing on partially-rendered GUIs".
  - In a pilot, recorded-delay replay succeeded on 55% of nine WeChat scenarios on the same device, and 11%, 33% and 66% on three other devices.
  - Developers' workaround of a 10x recorded wait reaches 100% but is very slow (217.5 s vs 23.2 s).
  - WeReplay classifies each streamed screenshot as fully or partially rendered (MobileNetV2: P 0.921, R 0.933, F1 0.927). It fires the next event when the screen is fully rendered, with a 60 s cap.
  - Results on 23 scenarios, same device: 100% replay at 18.45 s average vs SARA 39.1% (15.89 s) and the 10x wait 152.99 s. On three other devices WeReplay stayed at 100% while SARA reached 21.7%, 34.8% and 47.8%.

  — [WeReplay, arXiv 2308.06657](https://ar5iv.labs.arxiv.org/html/2308.06657)

### Inferences
- **Trigger candidates.** ego-recorder already records network requests with timing, so a single-demo Ringer variant is cheap. For step k, the candidates are the responses that started after step k−1's action and completed before step k's action. Drop those already claimed by earlier steps (Ringer's `REMOVEMATCHED` + `isAfter`). Match on host + path + method + params whose values don't look like nonces or timestamps.
- **Pruning.** With one demonstration there is no second trace to prune by, so the set will over-wait. That is safe by Ringer's "slow is safe" assumption but loses speed. Pruning options:
  - A Ringer- or WebRR-style self-replay at derive time.
  - Heuristic filters (resource type xhr/fetch/document; drop analytics, beacon and long-poll URLs; see §3).
- **Gap becomes a cap.** Keep the recorded gap only as an upper bound or diagnostic, not as a sleep. Ringer's own data shows that waiting for the target node alone suffices in about 9 of 21 cases. Playwright actionability is a stronger version of that: visible, stable, receives events, enabled. Response triggers matter for the rest: the paypal, yelp and target-style "acted before the page was ready" failures.
- **Hard cases.** Pure client-side delays (debounced inputs, animations, `setTimeout`) are not covered by response triggers. Covering them needs a DOM or visual-settling signal (ASE'24 DOM-diff, WeReplay rendering state), or a recorded-gap fallback for that one step.

### Gaps
- I did not fetch the Rousillon (UIST 2018) or Helena papers. I found no source describing whether they changed Ringer's synchronization; only secondary mentions that Rousillon scrapes distributed hierarchical data.
- A search summary claimed Barman's thesis ([EECS-2015-266](https://www2.eecs.berkeley.edu/Pubs/TechRpts/2015/EECS-2015-266.pdf)) reports a different benchmark count (29). I did not verify this.
- Ringer reports no precision/recall for the triggers themselves, only success rate vs speedup (Fig. 7).
- I did not research Mugshot, so whether it bears on wait inference is unverified.

## 2. How Playwright, DevTools Recorder / Puppeteer Replay and Selenium IDE synchronize replay, and what is captured at record time

### Takeaway
None of these tools replays recorded think-time by default: they wait on element readiness (Playwright actionability and retrying assertions, Puppeteer Locators, Selenium IDE's explicit `wait for element …` commands) and on attached or explicit navigation waits, bounded by per-step timeouts. At record time only navigation is captured automatically (DevTools `assertedEvents` via `beforeunload`; Playwright codegen signals attached to a click/press/fill within 5 s), while element waits and assertions are added by hand.

### Cited Findings
- **Playwright actionability checks:**
  - Visible: "non-empty bounding box and no `visibility:hidden`"; `opacity:0` counts as visible.
  - Stable: "maintained the same bounding box for at least two consecutive animation frames".
  - Enabled, Editable, Not Inert.
  - Receives Events: the element is the hit target at the action point.

  Per action: click/check/dblclick/tap use Visible, Stable, Receives Events, Enabled, Not Inert. fill/clear use Visible, Enabled, Editable, Not Inert. `press`, `focus`, `dispatchEvent` and `setInputFiles` have no checks. Failure gives a `TimeoutError`; `force` skips non-essential checks — [Playwright actionability](https://playwright.dev/docs/actionability)
- **Playwright navigation lifecycle.** A navigation is "committed" once response headers are parsed and session history is updated, then `domcontentloaded` and then `load` fire. `page.goto()` waits for `load` by default, including a client-side redirect before `load`. "When a click may trigger multiple navigations, explicitly wait for a specific URL with `page.waitForURL()`" — [Playwright navigations](https://playwright.dev/docs/navigations)
- **Hydration.** "If a page is not fully hydrated", Playwright may click before listeners attach and the click "has no effect" — [Playwright navigations](https://playwright.dev/docs/navigations)
- **Playwright waits:**
  - `waitUntil` values: `'commit'`, `'domcontentloaded'`, `'load'`, and `'networkidle'`. The last is "**DISCOURAGED** … no network connections for at least `500` ms … rely on web assertions to assess readiness instead".
  - `page.waitForNavigation` is deprecated: "inherently racy, please use page.waitForURL() instead"; "Usage of the History API to change the URL is considered a navigation".
  - `page.waitForTimeout`: "Never wait for timeout in production. Tests that wait for time are inherently flaky."

  — [Playwright Page API](https://playwright.dev/docs/api/class-page)
- **Playwright assertions.** Auto-retrying assertions default to a 5 s timeout. `expect.poll` and `expect().toPass` intervals default to `[100, 250, 500, 1000]`. `toPass` has timeout 0 by default. `toHaveURL` checks the page URL — [Playwright assertions](https://playwright.dev/docs/test-assertions)
- **Playwright codegen (source-derived, `recorderSignalProcessor.ts`, main as of Aug 2026).**
  - A main-frame navigation signal becomes a `navigate` (goto) action when there is no last action, or the last action is not `click`/`press`/`fill`, or more than 5000 ms have passed since it (`signalThreshold = isUnderTest() ? 500 : 5000`).
  - Left clicks and navigates are buffered for `kActionBufferTimeout = 500` ms. "another navigation after a navigation" supersedes the URL, so redirect chains collapse into one goto.
  - Popups, downloads and dialogs are recorded as signals on the preceding action.

  — [Playwright recorderSignalProcessor.ts](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/src/server/recorder/recorderSignalProcessor.ts), [recorder.ts](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/src/server/recorder.ts)
- **Puppeteer Replay schema.**
  - `StepType` has 14 values: `change, click, close, customStep, doubleClick, emulateNetworkConditions, hover, keyDown, keyUp, navigate, scroll, setViewport, waitForElement, waitForExpression`. There is no back, forward or reload type.
  - `BaseStep { timeout?; assertedEvents? }`, with `AssertedEventType.Navigation = 'navigation'` and `NavigationEvent { url?, title? }`.
  - `WaitForElementStep` has `operator ('>='|'=='|'<=', default '==')`, `count (default 1)`, `visible (default true)`, `properties`, `attributes`.
  - `WaitForExpressionStep { expression }`.

  — [puppeteer/replay Schema.ts](https://github.com/puppeteer/replay/blob/main/src/Schema.ts)
- **Puppeteer Replay runner.**
  - Default timeout is `opts?.timeout || 5000`; a step's timeout overrides the flow's.
  - Actions run through `locatorRace(step.selectors.map(... .locator(...)))`, with `.on('action', () => startWaitingForEvents())`. The navigation wait (`pageOrFrame.waitForNavigation({timeout})`) therefore starts at the moment of the action, avoiding the race.
  - It does not check URL or title.
  - `waitForElement` polls every 100 ms; `waitForExpression` uses `frame.waitForFunction`; `navigate` is `localFrame.goto(step.url)`.

  — [PuppeteerRunnerExtension.ts](https://github.com/puppeteer/replay/blob/main/src/PuppeteerRunnerExtension.ts)
- **Puppeteer Locators.** They wait until the element is in the viewport, visible or hidden, enabled, and "a stable bounding box over two consecutive animation frames". Each wait can be disabled (`setVisibility(null)`, `setWaitForEnabled(false)`, `setEnsureElementIsInTheViewport(false)`, `setWaitForStableBoundingBox(false)`) — [Puppeteer page interactions](https://pptr.dev/guides/page-interactions)
- **DevTools Recorder docs.**
  - It starts every recording with setViewport + navigate.
  - `assertedEvents` "can only be a single `navigation` event".
  - The default step timeout is 5000 ms and can be set per step or in Replay settings.
  - "Add assertion" creates a `waitForElement` step.
  - It replays "as fast as it can" by default. The speeds Normal, Slow, Very slow and Extremely slow apply only inside the Recorder.

  — [DevTools Recorder reference](https://developer.chrome.com/docs/devtools/recorder/reference)
- **DevTools Recorder auto-capture (source-derived, `RecordingSession.ts`).**
  - On `beforeUnload` after a step in the same target and frame, the last step gets `assertedEvents = [{type: navigation}]`. When the navigation lands, the URL and title are filled in (`#replaceUnloadWithNavigation`).
  - The assertion is deleted if the target closes.

  — [devtools-frontend RecordingSession.ts](https://chromium.googlesource.com/devtools/devtools-frontend/+/main/front_end/panels/recorder/models/RecordingSession.ts)
- **Selenium IDE commands.**
  - Explicit `wait for element editable / not editable / not present / not visible / present / visible` (locator, wait time ms).
  - `pause` (ms).
  - `set speed`: a global delay after each operation, default 0.
  - `open` "Opens a URL and waits for the page to load".
  - There is no go-back command.

  — [Selenium IDE commands](https://www.selenium.dev/selenium-ide/docs/en/api/commands)

### Inferences
- **Replay model.** The Playwright and Puppeteer model matches what ego-recorder's compiled script needs:
  1. An actionability wait before each action.
  2. An expectation wait after it: `waitForURL`, or `waitForResponse` matched by a Ringer-style expression.
  3. A per-step timeout, not a sleep.
- **Start expectation waits before the action.** Puppeteer Replay arms `waitForNavigation` at the locator's `action` event. In Playwright terms, create the `waitForResponse` / `waitForURL` promise before `click()` and await both.
- **Attaching navigations.** A beforeunload-to-step association (DevTools) or a time window plus action kind (Playwright: 5 s after click/press/fill) is how both tools auto-attach "this action caused that navigation". ego-recorder can adopt either.
- **Capture more at record time.** Nothing in these tools auto-records response or DOM-readiness waits. That is the gap Ringer fills, and ego-recorder's network capture can fill it. ego-recorder's existing "expectation (URL or specific response)" maps directly onto `waitForURL` / `waitForResponse`.

### Gaps
- I did not confirm whether current Playwright `click()` still waits for navigations it starts (the old `noWaitAfter` behavior). The navigations page only recommends `waitForURL`.
- I did not fetch the `page.waitForLoadState` and `waitForFunction` (polling `raf` vs interval) doc text; the page was truncated.
- I did not verify Selenium IDE's implicit element-lookup timeout during playback.

## 3. Signals that a step's effect is complete, and their pitfalls

### Takeaway
No single completion signal is reliable: network-idle breaks on long-polling, websockets, beacons and streaming (Playwright discourages it; browser-use filters requests heavily before using it), response triggers miss client-only delays, and DOM-diff "desired state" waits are the most robust published option but cost capture-time work. bfcache restores fire no load events, so a `load` wait after a back navigation can hang.

### Cited Findings
- **Puppeteer lifecycle.** `networkidle0`: "no more than 0 network connections for at least `500` ms". `networkidle2`: "no more than 2 network connections for at least `500` ms" — [Puppeteer lifecycle events](https://pptr.dev/api/puppeteer.puppeteerlifecycleevent). `page.waitForNetworkIdle` "will always wait at least the set IdleTime" — [Puppeteer waitForNetworkIdle](https://pptr.dev/api/puppeteer.page.waitfornetworkidle)
- **Playwright** marks `networkidle` (no connections for 500 ms) "DISCOURAGED" and says to rely on web assertions — [Playwright Page API](https://playwright.dev/docs/api/class-page)
- **browser-use `_wait_for_stable_network` (v0.1.40).**
  - It tracks only resource types `document, stylesheet, image, font, script, iframe…` and content types `text/html, text/css, application/javascript, image/, font/, application/json`.
  - It skips `websocket, media, eventsource, manifest, other` resource types, and content types containing `streaming, video, audio, event-stream, websocket, protobuf`.
  - It skips `data:`/`blob:` URLs, prefetch, and responses >5 MB.
  - It ignores about 30 URL substrings, including `analytics, tracking, telemetry, beacon, metrics, doubleclick, heartbeat, ping, alive, wss://, livechat, intercom, hotjar`.
  - Idle means no pending requests for `wait_for_network_idle_page_load_time` (code default 0.5 s), capped by `maximum_wait_page_load_time` (5 s); on the cap it logs pending requests and continues.

  — [browser-use 0.1.40 context.py](https://github.com/browser-use/browser-use/blob/0.1.40/browser_use/browser/context.py)
- **Ringer** prefers responses over DOM mutations: more than 600 DOM changes vs 35 responses after one click, with few DOM changes tied to readiness. It cannot capture `setTimeout` or animation delays — [Ringer §4.1, §7](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- **DOM-diff desired state (ASE'24).** It reached 92.31% completion vs 0% for Selenium explicit waits (single-condition waits), because one element's condition "is often not robust enough to handle the complicated testing scenarios" — [ASE'24](https://ece.uwaterloo.ca/~wshang/pubs/Haonan-ASE-2024.pdf)
- **Visual rendering state (WeReplay).** Animated content (GIFs, videos, ads) can be misclassified as partially rendered, and very small loading indicators can be missed — [WeReplay](https://ar5iv.labs.arxiv.org/html/2308.06657)
- **Element stability.** It means the same bounding box over two consecutive animation frames in both Playwright ([actionability](https://playwright.dev/docs/actionability)) and Puppeteer ([page interactions](https://pptr.dev/guides/page-interactions)).
- **bfcache and load events.** A bfcache restore "skips the network fetch, so `commit`, `domcontentloaded`, and `load` are not fired". Triggering a restore with `page.goBack()` "bypasses Playwright's lifecycle tracking", causing timeouts and a desynced `Page` — [Playwright navigations](https://playwright.dev/docs/navigations). On the extension side: "when a page is restored from bfcache, onDOMContentLoaded does not fire" — [chrome.webNavigation](https://developer.chrome.com/docs/extensions/reference/api/webNavigation)
- **Event ordering.** "There is no defined ordering between webNavigation events and webRequest events", and timestamps are only consistent with each other (clock skew) — [chrome.webNavigation](https://developer.chrome.com/docs/extensions/reference/api/webNavigation)

### Inferences
- **Signal hierarchy.** A sensible hierarchy for ego-recorder:
  1. The next step's locator actionability: always, and free.
  2. The step's recorded expectation, URL or specific response: precise.
  3. Ringer-style inferred response triggers for steps whose next action depends on data.
  4. A bounded "settle" fallback: filtered network quiet plus a short DOM-mutation quiet window, capped by the recorded gap × safety factor. Use it only where 1–3 give nothing, such as client-side debounce.
- **Filtering.** For network quiet, reuse browser-use-style filters. Use the recorder's own request log to auto-mark hosts that were never quiet during recording, i.e. long-poll/SSE/websocket endpoints with requests that stay open across many steps, as ignored.
- **Per-API time base.** Because webRequest and webNavigation have no defined mutual ordering, derive "response r preceded action a" from one consistent time base, ideally content-script `performance.now()` or a single SW clock. Do not mix API timestamps naively.
- **Back-navigation waits.** After a back navigation, wait on URL plus element (`waitForURL` / locator), not on `load`, because bfcache restores fire none of the load events.

### Gaps
- I found no primary-source quantitative comparison of requestAnimationFrame-based or `requestIdleCallback`-based "page settled" heuristics for web replay.
- I did not fetch Stagehand's `domSettleTimeoutMs` implementation or a primary source on long-polling detection heuristics.

## 4. Detecting back/forward and its delta in a Chrome MV3 extension

### Takeaway
The cheapest reliable back/forward signal is `"forward_back"` in `transitionQualifiers` on `webNavigation.onCommitted` and `onHistoryStateUpdated`; per current Chromium source (read, not run), a traversal keeps the entry's original `transitionType` (e.g. `"link"`) and script traversals get the qualifier too, which is why a transitionType-only recorder sees Back as an unexplained link commit. webNavigation gives no delta, so it must come from the page (Navigation API `navigate` with `navigationType === 'traverse'` and entry indices, or a DevTools-style entry-id comparison), and bfcache restores show up as `pageshow.persisted`, not in `PerformanceNavigationTiming.type`.

### Cited Findings
- **webNavigation qualifiers (docs).** `forward_back` is described as "The user used the Forward or Back button to initiate the navigation". `from_address_bar`, `client_redirect` ("JavaScript or meta refresh") and `server_redirect` ("HTTP headers") also exist. `onCommitted`, `onHistoryStateUpdated` and `onReferenceFragmentUpdated` all carry `transitionType` and `transitionQualifiers`. "start_page" replaces "auto_toplevel" for backwards compatibility — [chrome.webNavigation](https://developer.chrome.com/docs/extensions/reference/api/webNavigation)
- **Event order (docs).** `onBeforeNavigate → onCommitted → [onDOMContentLoaded] → onCompleted`. `onHistoryStateUpdated` "can fire any time after onDOMContentLoaded". During cross-process navigations, events from the old and new page can share a `frameId` (use `processId`) — [chrome.webNavigation](https://developer.chrome.com/docs/extensions/reference/api/webNavigation)
- **Source-derived, one dispatch path.** `WebNavigationTabObserver::HandleCommit` chooses the event:
  - `onReferenceFragmentUpdated` if same-document and only the ref changed,
  - else `onHistoryStateUpdated` if `IsSameDocument()`,
  - else `onCommitted`.

  All three go through `DispatchOnCommitted`. `DidStartNavigation` returns early for same-document navigations, so no `onBeforeNavigate` fires for them. For `IsServedFromBackForwardCache()` it immediately dispatches `onCompleted` after the commit — [web_navigation_tab_observer.cc](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/api/web_navigation/web_navigation_tab_observer.cc)
- **Source-derived, qualifier mapping.** `DispatchOnCommitted` computes qualifiers from `navigation_handle->GetPageTransition()`: `PAGE_TRANSITION_FORWARD_BACK → "forward_back"`, plus `CLIENT_REDIRECT`, `SERVER_REDIRECT` (also set when `WasServerRedirect()`), and `FROM_ADDRESS_BAR`. The event also carries `documentId`, `parentDocumentId`, `frameType` and `documentLifecycle` — [web_navigation_api_helpers.cc](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/api/web_navigation/web_navigation_api_helpers.cc)
- **Source-derived, where FORWARD_BACK comes from.** `NavigationControllerImpl::GoToIndex` does `pending_entry_->SetTransitionType(pending_entry_->GetTransitionType() | ui::PAGE_TRANSITION_FORWARD_BACK)`. The existing entry's core type (link/typed/…) is kept and the qualifier is OR-ed in. `GoToOffsetFromRenderer`, the path for renderer-initiated `history.go(n)`, and the Navigation API key path (`navigation_api_key` parameter) both call `GoToIndex`, so script traversals also get `forward_back` — [navigation_controller_impl.cc](https://chromium.googlesource.com/chromium/src/+/main/content/browser/renderer_host/navigation_controller_impl.cc)
- **Navigation API `navigate` event.** It fires centrally for link clicks, form submissions, back/forward and programmatic navigation. `navigationType` is one of `"push" | "replace" | "reload" | "traverse"`. Traversals "cannot be cancelled via preventDefault()". "Cross-origin navigations and cross-document traversals cannot be intercepted", but the event "still fires and can be used informatively". It shipped in Chrome 102 (`intercept()` in Chrome 105). The article lists Firefox 147 and Safari 26.2 support — [Chrome Navigation API article](https://developer.chrome.com/docs/web-platform/navigation-api)
- **NavigateEvent fields.** `userInitiated` is true for "clicking a link, submitting a form, or pressing the browser's "Back"/"Forward" buttons". The event also has `hashChange`, `destination` (a `NavigationDestination`), `info`, `sourceElement` and `signal`. Baseline status is "Baseline 2026, newly available" — [MDN NavigateEvent](https://developer.mozilla.org/en-US/docs/Web/API/NavigateEvent)
- **Entry index.** `NavigationHistoryEntry.index` is the index in `navigation.entries()`, "or `-1` if the entry does not appear in the list or if current document is not fully active" — [MDN NavigationHistoryEntry.index](https://developer.mozilla.org/en-US/docs/Web/API/NavigationHistoryEntry/index)
- **Entry key and dispose.** `key` "represents the current entry and its slot". `dispose` fires when an entry is pruned, e.g. after going back and then navigating — [Chrome Navigation API article](https://developer.chrome.com/docs/web-platform/navigation-api)
- **`currententrychange`.** It fires "for same-document navigations (e.g., `back()` or `traverseTo()`), replacements … or … `updateCurrentEntry()`…", "after the navigation is committed". It exposes `navigationType` and `from` (the entry navigated from), and replaces `hashchange`/`popstate` — [MDN NavigationCurrentEntryChangeEvent](https://developer.mozilla.org/en-US/docs/Web/API/NavigationCurrentEntryChangeEvent)
- **PerformanceNavigationTiming.type.** `"back_forward"` means "Navigation is through the browser's history traversal operation"; the other values are `"navigate"` and `"reload"` — [MDN PerformanceNavigationTiming.type](https://developer.mozilla.org/en-US/docs/Web/API/PerformanceNavigationTiming/type). "The Navigation Timing API only annotates page loads". For bfcache, use `pageshow` with `event.persisted === true`. web.dev's measurement recipe records a separate `back_forward_cache` type on persisted pageshow — [web.dev bfcache](https://web.dev/articles/bfcache)
- **HTML spec on reactivation.** Reactivating a document "after it has come out of bfcache" fires `pageshow` with persisted = true — [HTML spec, browsing the web](https://html.spec.whatwg.org/multipage/browsing-the-web.html)
- **DevTools Recorder's traversal detection (source-derived).**
  - On each page navigation it calls `resourceTreeModel.navigationHistory()` (CDP `Page.getNavigationHistory`) and compares the current entry `id` with the stored list of previous entry ids.
  - If the new current entry was already in the list (`lastHistory.includes(entry.id)`), or `entry.transitionType` is in `unrelatedNavigationTypes`, it appends a `navigate` step (URL load).
  - `unrelatedNavigationTypes` is `typed, address_bar, auto_bookmark, auto_subframe, generated, auto_toplevel, reload, keyword, keyword_generated, …`.

  — [devtools-frontend RecordingSession.ts](https://chromium.googlesource.com/devtools/devtools-frontend/+/main/front_end/panels/recorder/models/RecordingSession.ts)
- **MV3 and bfcache (Chrome 123+).** When a page with an open extension message port enters bfcache, "the underlying message channel is proactively closed from the content script side". The extension gets `onDisconnect`, and "the closed message channel won't be reopened". Before this change, a message to a cached page evicted it. The page is frozen ("no JavaScript execution is allowed"). The recommended fix is to reconnect in `pageshow` when `event.persisted` — [Chrome blog: bfcache extension messaging changes](https://developer.chrome.com/blog/bfcache-extension-messaging-changes)
- **`webNavigation.getAllFrames`** skips frames in `kInBackForwardCache` (source-derived) — [web_navigation_api.cc](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/api/web_navigation/web_navigation_api.cc)

### Inferences
- **Recorder fix.** Store `transitionQualifiers` (at least `forward_back`, `client_redirect`, `server_redirect`, `from_address_bar`) and `documentId`/`documentLifecycle` from `onCommitted` and `onHistoryStateUpdated`. Without the qualifier, a Back commit is indistinguishable from an unexplained `link` commit. That is exactly what produced the `goto (follows)` replay.
- **Delta in the content script.** In a `navigation.addEventListener('navigate', e => …)` listener, when `e.navigationType === 'traverse'`, compute `delta = e.destination.index - navigation.currentEntry.index` and send it with `e.destination.url`, `e.userInitiated` and `e.destination.key`.
  - For cross-document traversals this fires in the outgoing document. Send it before the page unloads, or also record `navigation.currentEntry.index`/`key` on every load and `currententrychange`.
  - Then compute the delta at derive time from consecutive indices: `onCommitted(forward_back)` plus index_before → index_after.
  - Fall back to a DevTools-style "entry key already seen" check.
- **Use `pageshow` for restores.** Listen for `pageshow` (persisted ⇒ bfcache restore, re-open the port) instead of `PerformanceNavigationTiming.type`. The latter stays `navigate` or `back_forward` from the original load and is not updated by restores or same-document traversals (web.dev says Navigation Timing only annotates page loads).
- **Index −1.** `index === -1` (entry not in `entries()`, or the document not fully active) needs handling. Record the URL and key so derive can still emit a traverse step with a goto fallback.
- **Back before recording.** If the user went Back before recording began, the commit itself is visible (onCommitted + forward_back, a negative delta), but the replay starts with a fresh history. See §5.

### Gaps
- **When `navigate` fires for cross-document traversals.** I did not verify the exact HTML-spec conditions ("checking if unloading is canceled" / "fire a traverse navigate event"). I believe the spec fires it only for the top-level traversable and when the destination is same-origin, but this needs checking. The Chrome article only says it fires for back/forward and cannot be intercepted cross-document.
- **Isolated world.** I did not verify that `window.navigation` listeners in a content script's isolated world receive `navigate` and `currententrychange`. It is expected, because platform `EventTarget`s are shared across worlds, but no primary source was found. A 10-line test extension would settle it.
- **`navigation.entries()` scope.** I did not confirm from a primary source that it covers only same-origin contiguous entries; the MDN pages fetched don't say.
- **Qualifier behavior was read, not run.** "`forward_back` is also set for script `history.go()` and the transitionType is the original entry's type" comes from reading Chromium source, not from an empirical test.
- I did not research the MV3 service-worker lifetime and event-wakeup caveats for webNavigation listeners.

## 5. How replay should reproduce a traversal, and how recorders handle the Back button

### Takeaway
Replay a traversal as a traversal (`page.goBack()`/`goForward()` or `history.go(delta)`), wait on URL plus locator rather than `load`, and fall back to `goto(url)` when the replay history lacks the entry (`goBack` returns `null`; an out-of-range `history.go` silently does nothing). Neither DevTools Recorder nor Playwright codegen records a Back step (both emit a plain URL navigation, the failure ego-recorder hit), and Playwright disables bfcache by default, so its traversals reload the entry rather than restore it from bfcache.

### Cited Findings
- **Playwright `goBack`/`goForward`.** `page.goBack()`: "If cannot go back, returns `null`"; `waitUntil` defaults to `load`; "**Testing Back/Forward Cache (BFCache) is not supported.**" `page.goForward()` is symmetric — [Playwright Page API](https://playwright.dev/docs/api/class-page)
- **Playwright and bfcache.** "Playwright disables BFCache by default in all browsers". A restore triggered with `page.goBack()` bypasses lifecycle tracking — [Playwright navigations](https://playwright.dev/docs/navigations)
- **`history.go`.** It is "asynchronous. Add a listener for the `popstate` event in order to determine when the navigation has completed". `go(0)` or no argument reloads. It throws `SecurityError` if the document is not fully active, and browsers may throttle or ignore calls made too frequently — [MDN History.go](https://developer.mozilla.org/en-US/docs/Web/API/History/go)
- **Out-of-range delta.** "traverse the history by a delta": "If allSteps[targetStepIndex] does not exist, then abort these steps." — [HTML spec](https://html.spec.whatwg.org/multipage/browsing-the-web.html)
- **Navigation API traversal.** `navigation.traverseTo(key)`, `back()` and `forward()` return `{ committed, finished }` — [Chrome Navigation API article](https://developer.chrome.com/docs/web-platform/navigation-api)
- **Scroll restoration.** In "auto" mode, "The user agent is responsible for restoring the scroll position upon navigation". In "manual" mode the page is responsible. Persisted user state is implementation-defined, e.g. "persist the values of form controls". "Restoring scroll position data might still happen at a later point" (e.g. when a NavigateEvent finishes or via `navigateEvent.scroll()`). Not restoring "does not imply that scroll positions will be left at any particular value" — [HTML spec](https://html.spec.whatwg.org/multipage/browsing-the-web.html); [MDN History.scrollRestoration](https://developer.mozilla.org/en-US/docs/Web/API/History/scrollRestoration)
- **Navigation API scroll.** For traversals and reloads, the browser restores the entry's last scroll position. With `intercept()`, scrolling happens after the handler's promise unless `scroll()` is called or `scroll: 'manual'` is set — [Chrome Navigation API article](https://developer.chrome.com/docs/web-platform/navigation-api)
- **bfcache behavior.**
  - A bfcache restore keeps the full page, with timers and promises paused and then resumed.
  - Without bfcache, the browser re-downloads, re-parses and re-executes, helped by the HTTP cache.
  - Blockers include `unload` listeners, `Cache-Control: no-store`, in-flight fetch/XHR, open IndexedDB/WebSocket/WebRTC, and a non-null `window.opener`.
  - DevTools Application > Back-forward Cache > Run Test reports the reasons.

  — [web.dev bfcache](https://web.dev/articles/bfcache)
- **DevTools Recorder and Back.** A navigation whose current history entry `id` was already in the previous history is recorded as `{type: 'navigate', url, assertedEvents:[navigation url/title]}`. Puppeteer Replay then executes it as `frame.goto(url)`. The schema has no back/forward step type — [RecordingSession.ts](https://chromium.googlesource.com/devtools/devtools-frontend/+/main/front_end/panels/recorder/models/RecordingSession.ts); [Schema.ts](https://github.com/puppeteer/replay/blob/main/src/Schema.ts); [PuppeteerRunnerExtension.ts](https://github.com/puppeteer/replay/blob/main/src/PuppeteerRunnerExtension.ts)
- **Playwright codegen and Back.** A main-frame navigation more than 5 s after the last click/press/fill, or after any other action, becomes `navigate` (rendered as `page.goto(url)`). The signal processor has no `goBack` path — [recorderSignalProcessor.ts](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/src/server/recorder/recorderSignalProcessor.ts)
- **Selenium IDE** has no go-back command; only `open` — [Selenium IDE commands](https://www.selenium.dev/selenium-ide/docs/en/api/commands)
- **Playwright MCP's `browser_navigate_back` tool** emits `await page.goBack();`. This is a search-result snippet about tool code, not codegen — [Playwright MCP tool listing](https://glama.ai/mcp/servers/Angeluis001/playwright-mcp/tools/browser_navigate_back)

### Inferences
- **Why traversal beats goto.** Per the HTML spec findings above, a traversal lets the browser restore the session entry's scroll position (in "auto" mode) and implementation-defined persisted state such as form values. A fresh `goto` creates a new entry and gets neither.
- **Proposed step.** `traverse { delta, expectUrl, expectKey?, fallback: goto(expectUrl) }`. Replay emits:
  - `goBack()` or `goForward()` with `waitUntil: 'commit'` for |delta| = 1, or `page.evaluate(d => history.go(d), delta)` otherwise.
  - Then `page.waitForURL(expectUrl, { timeout })`.
  - If `goBack` returns `null`, or the URL does not match within the timeout, then `goto(expectUrl)`.
- **Use `commit` or URL waits after a traversal.** A `load` wait hangs on bfcache restores (no load events). A URL wait also covers same-document traversals: Playwright treats History-API URL changes as navigations.
- **Seed the history.** For "Back pressed when the entry predates the replay", the replay can seed the history: when the recording shows a traversal to URL A whose entry was created before recording started, prepend a hidden `goto(A)` before the initial `goto(B)`. The later `goBack()` then traverses for real. The alternative is to accept the `goto` fallback and restore the recorded scroll position explicitly, since ego-recorder records scroll gestures and can record `scrollY` per commit.
- **Is bfcache needed?** For scroll fidelity, a non-bfcache traversal plus "auto" scroll restoration usually suffices. For SPA state (in-memory stores, open accordions), only bfcache or the site's own `history.state` survives.
  - Playwright disables bfcache by default, so replay will normally see a reload-traversal. An SPA that relies on bfcache may still differ from the recording.
  - Re-enabling bfcache in Playwright is unsupported by Playwright, per its docs. If ego-recorder replays through its own extension or CDP in a normal Chrome profile, bfcache stays on.
- **Same-document traversals.** `onHistoryStateUpdated` + `forward_back` should replay via `history.go(delta)` too: popstate-driven SPA routers restore their view. Then wait for URL plus the next locator.

### Gaps
- No source states whether Playwright's "disable BFCache" is a Chromium launch flag that can be overridden, or how replay fidelity differs measurably between bfcache and non-bfcache traversals.
- No primary source documents how reliably browser "auto" scroll restoration lands on SPA pages that re-render asynchronously after a traversal. The spec permits deferred restoration but sets no guarantee.

## 6. How a recorder should handle navigations that no recorded action explains

### Takeaway
Classify each top-level commit by `transitionType` plus `transitionQualifiers`: redirects merge into the causing step's URL expectation, `forward_back` becomes a traverse step, address-bar/bookmark/keyword/reload types become explicit `goto`/`reload` steps (DevTools' `unrelatedNavigationTypes`), and `link`/`form_submit` commits attach to a recent action (DevTools: `beforeunload` after the step; Playwright: within 5 s of a click/press/fill). Only commits still unattributed, such as JS navigations after a timer or response, should become a `follows` expectation that waits on the URL or a preceding response before falling back to `goto`.

### Cited Findings
- **Playwright codegen attribution rule.**
  - A main-frame navigation within 5000 ms after `click`/`press`/`fill` is attributed to that action and no goto is emitted.
  - Otherwise a `navigate` (goto) action is generated.
  - A repeated signal to the same URL as the last goto is dropped.
  - Consecutive navigations within 500 ms supersede each other, which collapses redirect chains to the final URL (`kActionBufferTimeout = 500`).

  — [recorderSignalProcessor.ts](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/src/server/recorder/recorderSignalProcessor.ts)
- **DevTools Recorder attribution rule.**
  - A `beforeUnload` right after a step marks that step with a pending navigation assertion.
  - When the navigation commits, the assertion gets its URL and title, unless the history entry is a revisit or its transitionType is "unrelated" (`typed, address_bar, auto_bookmark, auto_subframe, generated, auto_toplevel, reload, keyword, keyword_generated…`). In that case the pending assertion is removed and a separate `navigate` step is appended.

  — [RecordingSession.ts](https://chromium.googlesource.com/devtools/devtools-frontend/+/main/front_end/panels/recorder/models/RecordingSession.ts)
- **Redirect qualifiers.** `client_redirect` covers "redirects caused by JavaScript or meta refresh tags"; `server_redirect` "redirects caused by HTTP headers". Cross-site redirects "can produce repeated onBeforeNavigate and onErrorOccurred events before the final onCommitted" — [chrome.webNavigation](https://developer.chrome.com/docs/extensions/reference/api/webNavigation)
- **Source-derived.** `server_redirect` is also added whenever `navigation_handle->WasServerRedirect()` — [web_navigation_api_helpers.cc](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/api/web_navigation/web_navigation_api_helpers.cc)
- **Playwright `goto` and redirects.** `page.goto()` follows a client-side redirect that happens before `load` and waits for the redirected page — [Playwright navigations](https://playwright.dev/docs/navigations)
- **Ringer.** A JS-initiated effect that follows a response is the response-trigger case. Responses are aligned by host/path/type/constant params, and a timeout protects against overfit triggers — [Ringer §4](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)

### Inferences
- **Redirects are not steps.** With qualifiers recorded, most of today's `goto (follows)` steps either disappear or become something better. Redirect commits fold into the causing step's URL expectation: wait for the final URL with `waitForURL`, which tolerates intermediate URLs.
- **The rest.** Address-bar entries become explicit `goto` steps with no wait, since they are user actions. Traversals become `traverse` steps.
- **What `goto (follows)` remains.** It is left only for genuinely unattributed `link`/`form_submit`/`auto_*` commits: JS `location.assign` after a timer or response, a meta refresh without the `client_redirect` bit, or service-worker-initiated navigations.
- **Wait condition for "follows".** Replace the fixed 3 s with a wait on the recorded preceding response (if the navigation was preceded by a matching response in the log) or on the URL. Timeout = recorded latency from the previous step or response to the commit × safety factor, with a floor of a few seconds. Only then fall back to `goto`. The Playwright 5 s / DevTools beforeunload rules are reasonable defaults for "explained by action".
- **Subframes.** Record `frameId`, `parentFrameId` and `frameType`, and treat subframe commits (`auto_subframe`, `manual_subframe`) separately. DevTools treats `auto_subframe` as unrelated to user steps.
- **No backward compatibility needed.** The recording format can simply add `qualifiers`, `documentId`, `navEntryKey`, `navEntryIndex`, `scrollY` and `bfcacheRestore` fields per commit.

### Gaps
- I found no primary source quantifying how often real sites produce unattributed JS navigations, or the best attribution window. Playwright's 5000 ms is an implementation constant, not an evaluated value.
- I did not check how `chrome.webNavigation.onCreatedNavigationTarget` (new tab/window from `window.open` or target=_blank) should map to popup steps. Playwright codegen records these as `popup` signals on the preceding action ([recorder.ts](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/src/server/recorder.ts)).
