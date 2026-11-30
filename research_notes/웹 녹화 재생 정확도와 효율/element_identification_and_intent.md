# Robust target-element identification and user-intent inference for web record-and-replay

Scope note: tool behavior was read from current `main` source where possible (Playwright `packages/injected/src`, ChromeDevTools `devtools-frontend`, `puppeteer/replay`, Chromium `ui/events/gesture_detection`) as fetched on 2026-11-30. The Selenium IDE source is the npm `selenium-ide@4.0.1-beta.14` build (the Electron v4 line). Papers date from 2015 to 2025. Local ego-recorder code was read from this checkout to map the findings onto it.

## Q1. How Chrome DevTools Recorder (Puppeteer Replay), Playwright codegen, Selenium IDE, and Cypress Studio choose and store locators

### Takeaway
All four tools generate several candidates, check that each one resolves to the target, and order them by a fixed priority. Test-id attributes come first, then semantic (ARIA/role or text) locators, then id and attribute CSS, and positional CSS/XPath last. Playwright is the most careful: it scores candidates, retargets to the nearest interactive ancestor, caps `nth` at 5, and chains through a unique ancestor. Puppeteer Replay does not try selectors in order at replay. It races them.

### Cited Findings

**Chrome DevTools Recorder (record side)**
- It records five selector types: CSS, ARIA ("semantic selectors"), Text ("shortest unique text if available"), XPath, and Pierce (CSS that pierces shadow DOM). — [Chrome DevTools Recorder reference](https://developer.chrome.com/docs/devtools/recorder/reference)
- Default common test attributes are `data-testid`, `data-test`, `data-qa`, `data-cy`, `data-test-id`, `data-qa-id`, and `data-testing`. A custom "Selector attribute" replaces that list in the docs; in code it is added to the front of it. — [Recorder reference](https://developer.chrome.com/docs/devtools/recorder/reference); [SelectorComputer.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/SelectorComputer.ts)
- Documented priority without a custom attribute: 1) ARIA, 2) CSS (test attributes, then id, then regular CSS), 3) XPath, 4) Pierce, 5) shortest unique text. With a custom attribute: CSS with that attribute, XPath, ARIA, text. — [Recorder reference](https://developer.chrome.com/docs/devtools/recorder/reference)
- In code, `getSelectors` runs aria, css, xpath, pierce, text by default, and css, xpath, pierce, aria, text when a custom attribute is set. It keeps every truthy result and does not deduplicate. The docs leave pierce out of the custom-attribute order; this is a minor docs/code mismatch. — [SelectorComputer.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/SelectorComputer.ts)
- CSS algorithm (`computeCSSSelector`): declared test attributes have "the greatest priority". After that it tries a unique `#id` (no filter for generated-looking ids), then the bare tag if unique among siblings, then `input[type=…]`, then `tag.class` where no sibling shares the class. `tag:nth-of-type(n)` is the last resort and is flagged "not stable". `findMinMax` searches for the shortest ancestor chain that matches exactly one element, and each shadow root gets its own segment. It never uses `:nth-child`. — [CSSSelector.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/selectors/CSSSelector.ts)
- Text algorithm: `MINIMUM_TEXT_LENGTH = 12` and `MAXIMUM_TEXT_LENGTH = 64`. Text longer than 64 characters gives no selector ("probably irrelevant"). Otherwise it binary-searches for the shortest prefix that uniquely matches the node, then extends the prefix to the next space. — [TextSelector.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/selectors/TextSelector.ts)
- ARIA algorithm: it walks up from the node, crossing shadow hosts, and builds a path of `{name, role}`. Each path element must resolve to exactly one node (it queries with `maxResults = 2`). Role-only matching is allowed for ancestors but not for the target, so an unnamed target gets no ARIA selector unless a unique name+role match exists. The query "attempts to mimic" CDP `Accessibility.queryAXTree`. — [ARIASelector.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/selectors/ARIASelector.ts)
- Target choice: `getClickableTargetFromEvent` returns the first `Element` in `event.composedPath()` whose bounding rect has non-zero width and height. It does no semantic retargeting to a button or link. Offsets are `event.clientX - rect.x` and `event.clientY - rect.y`. `deviceType` is set only for `pen` or `touch`, and clicks with a negative offset (synthetic or keyboard clicks) are dropped. — [util.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/util.ts)
- The recorder listens to `pointerdown`, `click`, and `auxclick` in the capture phase. It caches the selectors computed at `pointerdown` and uses them for the click step. `duration` is recorded only when the press exceeds 350 ms. There is no movement or distance check between pointerdown and click. — [RecordingClient.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/RecordingClient.ts)

**Puppeteer Replay (storage and replay side)**
- Schema: `type Selector = string | string[]` and `selectors: Selector[]`, documented as "A list of alternative selectors that lead to selection of a single element". In an array selector, the last element selects the target and earlier ones select ancestors; after a shadow host, the next part is evaluated against `shadowRoot`. Frames use a separate `frame: number[]` index path. Prefixes are `aria/`, `xpath/`, `text/`, and `pierce/`. — [Schema.ts](https://raw.githubusercontent.com/puppeteer/replay/main/src/Schema.ts)
- `ClickAttributes` are `deviceType?: 'mouse' | 'pen' | 'touch'`, `button?`, and `offsetX`/`offsetY` ("relative to the top-left corner of the element content box"; defaults to the center). `duration` defaults to 50 ms. — [Schema.ts](https://raw.githubusercontent.com/puppeteer/replay/main/src/Schema.ts)
- Replay: click, doubleClick, hover, change, and scroll pass all selectors to `locatorRace(...)`, so whichever selector resolves first wins. `waitForElement` instead loops over the selectors in order and takes the first non-empty result. The default timeout is 5000 ms, overridable per step or per flow. — [PuppeteerRunnerExtension.ts](https://raw.githubusercontent.com/puppeteer/replay/main/src/PuppeteerRunnerExtension.ts); [Recorder reference](https://developer.chrome.com/docs/devtools/recorder/reference)

**Playwright codegen (current `main`)**
- Docs: the generator "figure[s] out the best locator, prioritizing" role, text, and test-id locators. If several elements match, it will "improve the locator to make it resilient" and unique. — [Playwright codegen docs](https://playwright.dev/docs/codegen)
- Score constants in `selectorGenerator.ts` (lower is better): `kTestIdScore=1`, other `data-test*` attributes 2, iframe name/title 10, role with name 100 (exact 105), placeholder 120, label 140, alt 160, text 180, title 200, text regex 250, CSS id 500, role without name 510, input type/name 520, tag 530, `kNthScore=10000`, and `kCSSFallbackScore=10000000`. — [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts)
- Search: candidates are sorted by score, and each is run with `querySelectorAll`. The first one that matches exactly the target wins. A non-unique match gets an `nth=` suffix, but "Do not generate locators with nth=6 or worse" (`if (index > 5) continue;`). Ancestor chaining (`parent >> target`) skips ancestors that match more than 5 elements, that don't improve the match, or that can't beat the current best score. Ancestor text is not used when the target candidate is already text-based. The last fallback is a CSS path of id, classes, and `:nth-child`. — [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts)
- Text handling: exact text is used only up to 80 characters. Alternatives strip leading or trailing numbers and are trimmed at word boundaries to 80 and 30 characters. GUID-like ids are ignored. Names made only of private-use characters are rejected. Long selectors get a length penalty of up to 10 points. — [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts)
- Retargeting: unless the element is an `input`, `textarea`, `select`, or contenteditable, the generator moves to the closest visible ancestor matching `button,select,input,[role=button],[role=checkbox],[role=radio],a,[role=link]` before generating. — [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts)
- Recorder: a click on a checkbox or radio with `event.detail === 1` records `check`/`uncheck`. Clicks on `SELECT`, `OPTION`, range, and native-picker inputs are ignored; their values come from `onInput`. Clicks with `event.detail === 0` (keyboard-activated) are recorded from `keydown` instead. `onMouseDown` snapshots the hovered model, so the selector reflects what was under the pointer at press time. Drags are not recorded. — [recorder.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/recorder/recorder.ts)
- Strictness: "Locators are strict". An action throws if more than one element matches, while multi-element operations such as `count()` are fine. `first()`, `last()`, and `nth()` are "not recommended". — [Playwright locators](https://playwright.dev/docs/locators)
- `getByRole` `name` matching "is case-insensitive and searches for a substring" by default, and `exact` makes it case-sensitive and whole-string. `includeHidden` defaults to matching only elements that are not hidden per ARIA. — [Page.getByRole API](https://playwright.dev/docs/api/class-page#page-get-by-role)
- Since 2025, Playwright Test Agents include a **healer**. It replays the failing steps, "inspects the current UI to locate equivalent elements or flows", "suggests a patch (e.g., locator update, wait adjustment…)", and re-runs until the test passes or guardrails stop it. — [Playwright Test Agents](https://playwright.dev/docs/test-agents)

**Selenium IDE (v4 source)**
- Builders run in declared order ("order listed dictates priority"): `css:data-test-id`, `id`, `linkText`, `name`, `css:data-attr`, `css:finder` (uses `@medv/finder`), `xpath:link`, `xpath:img` (alt, then title, then src), `xpath:attributes` (preferred `['id','name','value','type','action','onclick']`), `xpath:idRelative`, `xpath:href`, `xpath:position`, `xpath:innerText`. — [locator-builders.ts (selenium-ide@4.0.1-beta.14)](https://cdn.jsdelivr.net/npm/selenium-ide@4.0.1-beta.14/src/browser/windows/PlaybackWindow/preload/locator-builders.ts)
- `buildAll` first moves up to the nearest visible ancestor. It keeps every `[locator, builderName]` pair whose `findElement(locator)` returns the same element; this is a first-match check, not a uniqueness check. `build()` returns the first pair, and `setPreferredOrder` re-sorts the builders. — [locator-builders.ts](https://cdn.jsdelivr.net/npm/selenium-ide@4.0.1-beta.14/src/browser/windows/PlaybackWindow/preload/locator-builders.ts)
- "Selenium IDE records multiple locators for each element it interacts with. If one locator fails during playback, the others will be tried until one is successful." — [Selenium IDE homepage](https://www.selenium.dev/selenium-ide/)

**Cypress Studio (current docs, beta)**
- Default selector priority: `data-cy`, `data-test`, `data-testid`, `data-qa`, `name`, `id`, `class`, `tag`, `attributes`, `nth-child`, customizable through `Cypress.ElementSelector`. It records `.click()`, `.type()`, `.check()`, `.uncheck()`, and `.select()`. Studio is labeled beta, and Studio AI requires Cypress 15.11.0 or later. It does not support iframes, Shadow DOM, or multiple origins. — [Cypress Studio docs](https://docs.cypress.io/app/guides/cypress-studio)

### Inferences
- The shared ladder is: test-id, then accessible role+name or label or text, then stable id or `name`, then attribute CSS, then structural CSS with `nth` last. Every tool requires a uniqueness check at record time. ego-recorder's `locators()` in [derive.rs](file:///Users/hj/study/hj-agent-tools/external/chrome-extensions/ego-recorder/src/derive.rs) already orders testid, role+name, id, name attr, role+label, css. The weak part is the last rung: `cssPath()` in [content.ts](file:///Users/hj/study/hj-agent-tools/external/chrome-extensions/ego-recorder/extension/src/content.ts) emits `:nth-of-type` at every level up to the first non-numeric id, with no minimal-uniqueness search. Chrome's `findMinMax` (shortest unique chain, nth-of-type only where sibling tag, type, and class all fail) and Playwright's capped `nth` with unique-ancestor chaining are both direct replacements.
- Puppeteer Replay's race shows that order matters less than agreement. If two locators resolve to different elements, a race or a first-success fallback silently picks one. An ego-recorder runtime that tries locators in order could instead resolve all of them and require the top-ranked hits to agree, falling back to similarity scoring only when they disagree or all fail. This is LML-style voting; see Q2.
- None of the four tools uses `data-swiper-*`, class names, or index-in-container as a primary signal. Cypress puts `class` above `tag`, but only behind test attributes, `name`, and `id`.

### Gaps
- The Chrome Recorder docs do not say whether touch gestures other than tap-clicks (swipes, drags) are recorded. The code only sets `deviceType: 'touch'` on click steps. I did not find Recorder documentation on swipe recording.
- I did not read the `locatorRace` implementation in Puppeteer, so it is unconfirmed whether a selector that resolves later but is more precise can lose the race.
- I did not inspect Selenium IDE playback code for the fallback order. Only the homepage claim was verified.
- The Cypress docs fetched do not document `Cypress.ElementSelector` options in detail.

## Q2. Research on multi-locator and similarity-based element localization (Similo, VON Similo, Robula+, COLOR, LML, Healenium, Ringer)

### Takeaway
Using many weak signals beats any single locator. On the same 598 elements, the best single XPath generator (Robula+) failed on 35%, LML multi-locator voting at its theoretical limit on 24%, and Similo's weighted similarity on 12%. Later work pushed accuracy on broken locators to about 95–99%. The most predictive attributes are human-facing ones: visible text, neighbor text, `name`, `type`, `aria-label`, and location. `class`, absolute XPath, `href`/`src`, and inline style are fragile.

### Cited Findings

**Robula+ (Leotta, Stocco, Ricca, Tonella, JSEP 2016)**
- The algorithm starts from `//*` and applies seven specializations to the head of the XPath in a fixed order: `transfConvertStar`, `transfAddID`, `transfAddText`, `transfAddAttribute`, `transfAddAttributeSet`, `transfAddPosition`, `transfAddLevel`. It returns the first locator that is unique. Position is used only after attributes and attribute sets, and new levels are added last to keep locators short. — [Robula+ paper (PDF)](https://sepl.dibris.unige.it/publications/2016-leotta-JSEP.pdf)
- Attribute priority (after id, which has its own transformation) is `name, class, title, alt, value`, then other attributes in DOM order. The blacklist is `src, href, onclick, onload, tabindex, width, height, size, maxlength, style`: paths change across releases, JS handlers are volatile, tabindex shifts, and dimensions and inline styles change. — [Robula+ paper](https://sepl.dibris.unige.it/publications/2016-leotta-JSEP.pdf)
- Rationale data from the authors' earlier suites: fewer than 2% of 459 id locators broke, and 12% of 473 LinkText locators broke. — [Robula+ paper](https://sepl.dibris.unige.it/publications/2016-leotta-JSEP.pdf)
- Results: Robula+ "reduces the locators fragility on average by 90% w.r.t. absolute locators and by 63% w.r.t. Selenium IDE locators". On the 277 elements where Selenium IDE used XPath, 146 (53%) of IDE locators broke versus 35 (13%) for Robula+. Average Robula+ locator length was 1.29 levels, and generation took about 0.17 s per locator. — [Robula+ paper](https://sepl.dibris.unige.it/publications/2016-leotta-JSEP.pdf)

**LML multi-locator (Leotta et al., ICST 2015), as summarized in the Similo paper**
- LML runs several single-locator generators and votes on the result. It has four variants: unweighted worst order, unweighted best order, weighted (votes weighted by resilience measured on a corpus), and theoretical limit (correct if any single locator is correct). Weighted LML had "about 30% fewer broken locators" than Robula+, and the theoretical limit had about 16% fewer than weighted. — [Similo paper (arXiv 2208.00677)](https://arxiv.org/pdf/2208.00677)

**Similo (Nass, Alégroth, Feldt, Leotta, Ricca, TOSEM 32(3), 2023)**
- Similo compares 14 locator parameters of every visible candidate with the recorded target: Tag, Class, Name, Id, HRef, Alt, Absolute XPath, ID-relative XPath, IsButton, Location (x,y), Area (w×h), Shape (w/h), Visible Text, and Neighbor Texts. — [Similo paper](https://arxiv.org/pdf/2208.00677)
- Comparison operators:
  - `equalsIgnoreCase` for Tag, Id, Name, and IsButton (derived from tag, type, and class).
  - Normalized Levenshtein for Class, HRef, Alt, both XPaths, and Visible Text. Visible Text is the first non-blank of text, value, and placeholder.
  - Euclidean distance for Area and Shape.
  - Location scores 1 at the same position, 0 beyond 100 px, and linear in between.
  - Neighbor Texts is the word-overlap ratio of space-separated words from nearby visible elements, so 5 of 10 common words scores 0.5.
  — [Similo paper](https://arxiv.org/pdf/2208.00677)
- Weights: all started at 1. "More stable" parameters got 1.5: Name and Id ("designed to be unique"), Visible Text and Neighbor Texts ("guide the human user"), Tag ("seldom changes"), plus others the COLOR study found stable. The rest got 0.5. The authors call this a simple, non-optimized choice. — [Similo paper](https://arxiv.org/pdf/2208.00677)
- Results on 598 elements from 40 popular sites (non-located %): Absolute XPath 79%, ID-relative XPath 59%, Selenium IDE 47%, Montoto 46%, Robula+ 35%, LML theoretical limit 24% (146), Similo 12% (72). Locating one element took on average 2.96 ms on a single thread. — [Similo paper](https://arxiv.org/pdf/2208.00677)
- Failure case from Aliexpress: Levenshtein rated the target text "Home & Garden" closer to the wrong "Home Improvement" (0.43) than to the correct "Home" (0.30). That outweighed XPath similarity that slightly favored the correct node (0.91 vs 0.89), giving a total of 3.21 for the wrong node against 3.12. — [Similo paper](https://arxiv.org/pdf/2208.00677)

**VON Similo (Nass, Coppola, Alégroth, Feldt, arXiv 2301.03863, 2023)**
- The idea: one visual element is often built from several DOM nodes that overlap on screen ("Visually Overlapping Nodes"). VON Similo groups them so that matching any member counts. On 1,163 manually mapped element pairs across releases of the 40 most popular sites, it reached 94.7% accuracy against Similo's 83.8%. — [VON Similo abstract](https://arxiv.org/abs/2301.03863)

**VON Similo LLM (Nass, Alégroth, Feldt, arXiv 2310.02046, 2023)**
- GPT-4 picks among VON Similo's top-ranked candidates. On 804 pairs from 48 apps, failures fell from 70 to 39, "a 44 percent reduction". The method is slower and has API cost; no figures are given. — [VON Similo LLM abstract](https://arxiv.org/abs/2310.02046)

**Kluge & Stocco, "Web Element Relocalization in Evolving Web Applications" (arXiv 2505.16424, 2025, submitted to EMSE)**
- Replication: Similo measured 88.99% (original 88.64%), and VON Similo 93.64% (original 94.1%). — [Kluge & Stocco 2025](https://arxiv.org/html/2505.16424v1)
- Extended benchmark: 10,376 pairs from 30 sites over 16 versions. Similo reached 99.0% exact match on all elements and 95.8% on elements whose original locators broke. HybridSimilo and Similo++ with optimized weights reached 98.8% on broken locators. HybridSimilo scored 95.51% against LLM VON Similo's 95.0% on the LLM benchmark. VON Similo did worse than Similo on exact match (91.0% vs 99.0% on the extended benchmark, 77.5% vs 86.6% on the Similo benchmark). — [Kluge & Stocco 2025](https://arxiv.org/html/2505.16424v1)
- Optimized weights consistently favored `name`, `type`, `aria-label`, location, visible text, neighbor text, and attributes. `class` and `is_button` ranked low or were dropped. Measured stability was 96% for `type` and 82% for `aria-label` across versions. Common failures were large attribute changes (a button turned into a styled span), location outweighing text, and icon swaps. — [Kluge & Stocco 2025](https://arxiv.org/html/2505.16424v1)
- Cost context cited there: a repair takes 0.60 h with id locators and 3.05 h with XPath locators (from Leotta et al.). — [Kluge & Stocco 2025](https://arxiv.org/html/2505.16424v1)

**COLOR (Kirinuki et al., SANER 2019) and WATER**
- COLOR recommends repairs from 19 properties: id, class, name, value, type, tag name, alt, src, href, size, onclick, height, width, XPath, X-axis, Y-axis, link text, label, and image. WATER uses id, xpath, class, linkText, name, tagname, coord, clickable, visible, zindex, and an image hash. — [Similo paper, Table 1](https://arxiv.org/pdf/2208.00677)
- COLOR's top-ranked recommendation was correct in 77–93% of cases on four open-source apps. This figure comes from a search-result summary of the paper and the author's dissertation, not from reading the paper. — [Kirinuki dissertation (Osaka U.)](https://ir.library.osaka-u.ac.jp/repo/ouka/all/91985/33302_Dissertation.pdf)
- A 2026 ICPC industrial replication of COLOR in CI reports limits from missing element data, dynamically generated locators, and sparse or volatile attributes. — [ICPC 2026 RENE track listing](https://conf.researchr.org/details/icpc-2026/icpc-2026-replications-and-negative-results--rene-/5/Industrial-Replication-of-COLOR-Locator-Repair-in-Continuous-Integration-and-Failure)

**Ringer (Barman, Chasins, Bodik, Gulwani, OOPSLA 2016)**
- At record time Ringer saves many features per node:
  - node object attributes
  - `getBoundingClientRect` features such as width
  - `getComputedStyle` features such as font
  - portions of the node text
  - XPath and XPath-like expressions
  - features of parent, child, and sibling nodes
  At replay, `SIMILARITY` adds an attribute's weight to the score for each exact attribute match, and the highest-scoring node wins. Only some subset of features has to match. — [Ringer paper (PDF)](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- Uniform weights beat weights learned by linear regression and by SVM, even when the learned models were tested on their training sites. The authors read this as "past changes to a website are not good predictors of future changes". — [Ringer paper](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- Node-addressing study: 5,928 clickable, navigating nodes from 30 top sites, checked daily, with node identity defined by post-click URL. At day 31, similarity found 81.4% versus 60.2% for iMacros (text plus index), which is 1.35× iMacros and 1.60× ATA-QV. Under the strict lower-bound metric the margins were 1.08× and 1.58×. The abstract adds that after 37 days similarity still identified 83%, "22 percentage points more than the next best". — [Ringer paper](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- End to end: 25 of 34 benchmarks (74%) replayed against 6 (18%) for CoScripter. Over three weeks, 22 of the 24 that initially ran (92%) kept running. — [Ringer paper](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)

**Healenium**
- Healenium stores the last successful locator as a baseline. On `NoSuchElement` it runs its "LSC algorithm" over the current page and the previous successful locator path, produces "a list of healed locators", and acts with the highest-scoring one. — [How Healenium works](https://healenium.io/docs/how_healenium_works)
- Configuration keys are `recovery-tries`, `score-cap` (sample 0.6; "0.5 means healing applies when the match is at least 50%"), `heal-enabled`, `hlm.server.url`, and `hlm.imitator.url`. — [healenium-web README](https://github.com/healenium/healenium-web)
- Secondary sources describe the comparison as LCS over the saved subtree path. The official page spells it "LSC" and gives no weights. — [qaskills blog](https://qaskills.sh/blog/healenium-selenium-self-healing-guide)

### Inferences
- For ego-recorder, the evidence supports a two-tier runtime. Tier 1 keeps the strict ordered locators. Tier 2 fires when all of them fail or they disagree, and runs a Similo or Ringer style scorer over visible candidates of a compatible role. Similo needs only about 3 ms per lookup, which is negligible next to CDP round-trips.
- Similo uses hand-picked 1.5/0.5 weights, Ringer found uniform weights best, and Kluge & Stocco optimized weights. Learned weights helped on a large benchmark, but Ringer's result warns against fitting them to one site. A reasonable default is equal or near-equal weights with a few strong human-facing features (accessible name or text, neighbor text, role/type, `aria-label`, location), plus an ambiguity margin: refuse to act if the top two scores are close.
- The Similo failure case shows that whole-string Levenshtein on text is risky for related labels ("Home & Garden" vs "Home"). Token or word overlap, or exact match after normalization, is safer for product and option names such as `블랙 / 블루`.
- VON's idea maps directly to the observed carousel problem. The `img`, the `figure`, the `a`, and the slide `div[role=group]` overlap on screen. Treating them as one visual group at replay, and acting on the group's interactive member, would let a recording made on any member resolve to the link.
- Robula+'s blacklist (`href`, `src`, `style`, dimensions, `tabindex`, inline handlers) conflicts with Similo's use of HRef (weight 0.5, Levenshtein). The two can be reconciled: drop these attributes from generated selectors, but keep them as low-weight similarity features.

### Gaps
- I did not read the full COLOR paper. Per-attribute stability figures and its exact weighting are not verified here.
- Healenium's node-attribute weights and scoring formula are not documented in the sources I reached.
- Testim and mabl self-healing mechanisms were not researched. I found no primary engineering source with concrete weights in the time available.
- No study found measures the robustness of ARIA role+name locators (Playwright `getByRole`) directly. The nearest evidence is Kluge & Stocco's 82% stability for `aria-label` and the strong weight of visible text.

## Q3. How recorders infer intent: from raw pointer target to actionable element, click vs slipped tap vs swipe, and step purpose

### Takeaway
The browser's own `click` already goes to the nearest common ancestor of the press and release targets. Recorders still have to retarget from a decorative leaf (`img`, `span`) to the semantic control. Playwright does this with a closest-interactive-ancestor list. Chrome Recorder does not retarget; it keeps the first non-zero-size node in the event path. Separating taps from swipes depends on movement thresholds (Chromium 15 px, Swiper 5 px), on `pointercancel` and `defaultPrevented`, and on whether the page let the click through. Swiper and the ARIA carousel pattern make slide `div`s `role=group` with positional names, so a slide is a container and never the thing a user meant to click.

### Cited Findings
- UI Events: when the mousedown and mouseup targets differ, `click` fires on their nearest common inclusive ancestor. Chrome has done this since at least Chrome 34, Firefox matched it in Firefox 63, and WPT covers it ("Click targets the nearest common ancestor"). — [W3C bug 25657](https://www.w3.org/Bugs/Public/show_bug.cgi?id=25657); [Mozilla bug 1004895](https://bugzilla.mozilla.org/show_bug.cgi?id=1004895); [WPT test](https://arai.searchfox.org/firefox-main/source/testing/web-platform/tests/uievents/click/click_event_target_child_parent.html)
- Playwright retargets non-editable elements to the closest visible `button,select,input,[role=button],[role=checkbox],[role=radio],a,[role=link]` before generating a locator. Its recorder takes the target from `deepEventTarget` (walks `composedPath()`, skipping its own overlay) and captures the hovered model at `mousedown`. — [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts); [recorder.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/recorder/recorder.ts)
- Chrome Recorder keeps the first composed-path element with a non-zero rect and has no movement check between `pointerdown` and `click`. — [util.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/util.ts); [RecordingClient.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/RecordingClient.ts)
- Selenium IDE climbs to the nearest visible ancestor before building locators. — [locator-builders.ts](https://cdn.jsdelivr.net/npm/selenium-ide@4.0.1-beta.14/src/browser/windows/PlaybackWindow/preload/locator-builders.ts)
- Chromium gesture defaults in `gesture_configuration.h` (current `main`):
  - `max_touch_move_in_pixels_for_click_ = 15`
  - `span_slop_ = 30` (2× the click slop)
  - `max_distance_between_taps_for_double_tap_ = 20`
  - `long_press_time_in_ms_ = 500`
  - `show_press_delay_in_ms_ = 150`
  - `max_tap_count_ = 3`
  - `min_fling_velocity_ = 30`
  — [gesture_configuration.h](https://chromium.googlesource.com/chromium/src/+/main/ui/events/gesture_detection/gesture_configuration.h)
- On Android, Chromium takes the click slop from the platform's `ViewConfiguration::GetTouchSlopInDips()`. An older gesture-detector header gives a touch-slop default of 8 DIPs, so this value may be outdated. — [gesture_configuration_android.cc (older revision)](https://chromium.googlesource.com/chromium/src/+/d4afc97b7/ui/events/gesture_detection/gesture_configuration_android.cc); [gesture_detector.h](https://chromium.googlesource.com/chromium/src/+/lkgr-android-internal/ui/events/gesture_detection/gesture_detector.h)
- `pointercancel` fires when, after `pointerdown`, "the pointer is then used to manipulate the viewport by panning, zooming, or scrolling", or when `touch-action` prevents the input from continuing. `pointerout` and `pointerleave` follow. — [MDN pointercancel](https://developer.mozilla.org/en-US/docs/Web/API/Element/pointercancel_event)
- Swiper defaults: `threshold: 5` ("If 'touch distance' will be lower than this value then swiper will not move"), `preventClicks: true` ("prevent accidental unwanted clicks on links during swiping"), `preventClicksPropagation: true`, `shortSwipes: true`, `longSwipesRatio: 0.5`, `slideToClickedSlide: false`, `touchStartPreventDefault: true`. — [Swiper API](https://swiperjs.com/swiper-api)
- The Swiper a11y module defaults to `slideRole: 'group'` and `slideLabelMessage: '{{index}} / {{slidesLength}}'`, so each slide is a `role=group` named by its position. — [Swiper API (a11y)](https://swiperjs.com/swiper-api)
- WAI-ARIA APG carousel: slides are `role=group` with `aria-roledescription="slide"`, or `tabpanel` in tabbed carousels. Positional labels such as "3 of 10" are a fallback "when no unique slide names exist". — [APG Carousel pattern](https://www.w3.org/WAI/ARIA/apg/patterns/carousel/)
- WAI-ARIA 1.2: `group` gets its name from author markup only (Name From: author). Name-from-contents roles include `button`, `link`, `cell`, `checkbox`, `option`, `radio`, `switch`, `tab`, `menuitem*`, `heading`, `treeitem`, `tooltip`, and `row`. — [WAI-ARIA 1.2](https://www.w3.org/TR/wai-aria-1.2/#group)
- Ringer records low-level DOM events in the capture phase and replays them with `dispatchEvent`. Synthetic events are untrusted: a dispatched click does not set `checkbox.checked`. Ringer also cannot replay inertia-based interactions (Google Maps) because it does not reproduce timing between events. — [Ringer paper](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- Inferring what a step was for:
  - Ringer checks user-specified invariant text that must appear after replay, and infers triggers by matching server-response URL features so it waits for the right response before the next action.
  - Its node-identity ground truth was the URL reached by the click.
  - Playwright's recorder has an autoexpect mode that takes an ARIA snapshot and finds newly appeared elements (`findNewElement`) to attach a precondition or expectation.
  — [Ringer paper](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf); [recorder.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/recorder/recorder.ts)
- ego-recorder today: mouse clicks go through `clickable(raw) = raw.closest(CONTROL)`. `CONTROL` covers `button,a[href],input,select,textarea,summary,label,[onclick]` and interactive roles (button, link, checkbox, radio, switch, tab, menuitem*, option, combobox, slider, spinbutton, textbox, searchbox, treeitem), but not `group`. Wheel, drag, and touch gestures call `describe(gesture.target)` with no `clickable()` retargeting. `CLICK_SLIP_PX = 24`. `accessibleName()` falls back to `textContent` for any element, including `role=group`. `clickWins()` drops a click whose `defaultPrevented` is set, keeps taps, and drops drags that travel more than 24 px. — [content.ts](file:///Users/hj/study/hj-agent-tools/external/chrome-extensions/ego-recorder/extension/src/content.ts)

### Inferences
- The observed "clicked the slide's `role=group` div" failure fits the code. A touch or tap step is described from the raw gesture target, which is never retargeted. Even a mouse click can land on a slide `div` when the link does not wrap the hit point; for example, the link may be a sibling overlay, or the user hit padding. Recommended record-time retargeting, applied to every pointer kind including taps:
  1. Take the composed path, or the common ancestor of the down and up targets.
  2. Walk up to the closest interactive element, using Playwright's list plus tab, option, and menuitem.
  3. If no interactive ancestor exists, look for an interactive descendant or an overlapping sibling under the anchor point, using `elementsFromPoint` filtered by role. This is the VON idea.
  4. Never stop at `group`, `region`, `listitem`, `figure`, or `img` unless nothing interactive overlaps.
  5. Store the raw target too, as a secondary fingerprint.
- Accessible names should follow the spec. `role=group` should not take `textContent` as its name, and Swiper's generated name (`3 / 10`) is positional and must be treated as an index, not identity. Calling CDP `Accessibility.queryAXTree`, which Chrome's ARIA selector imitates, or a spec-conformant accname library avoids hand-rolled divergence.
- Tap versus swipe classification:
  - A tap is total travel of 15 px or less (Chromium's click slop) with no `pointercancel` and a `click` that the page did not prevent.
  - When Swiper is present, any travel beyond `threshold` (5 px) has already moved the carousel, so the page will suppress the click (`preventClicks`).
  - ego-recorder's 24 px is looser than Chromium's 15 px. It can label a short swipe as a "tap that slipped" when the page itself treated it as a drag. The page's verdict (`defaultPrevented` click, `pointercancel`, a slide-change event) should outrank a fixed pixel threshold.
- Step purpose: store a cheap post-condition per step (URL change, a newly visible element's role and name, a changed active slide index, `aria-expanded` or `aria-selected` flips). Replay can then verify that a step did what it was for, and pick among ambiguous candidates by which one produces the expected effect. This follows Ringer's post-click URL identity and Playwright's autoexpect.

### Gaps
- I did not find Chrome DevTools Recorder or Playwright codegen docs on how mobile-emulated touch swipes are recorded. Both appear to record only taps as clicks.
- I did not confirm the current desktop default for Chromium's touch slop at the DIP level, or whether platform overrides change the header default of 15.
- Swiper's runtime rule for when it sets `allowClick = false` was not read from source. Only the documented parameters were verified.

## Q4. How to express locators for list or carousel items so they survive re-ordering and lazy rendering

### Takeaway
Scope the locator to a semantic container, then identify the item by stable content such as a link's accessible name, image `alt`, `href` path, or product text, never by index. Treat index (Swiper `n / N`, `:nth-of-type`) as a weak hint. For lazily rendered or virtual slides, replay needs an explicit "advance until present" loop, because no locator matches an element that is not in the DOM.

### Cited Findings
- Playwright list guidance: narrow by `filter({ hasText })`, `filter({ has })`, or `filter({ hasNot })`, with filters relative to the original match. `nth()` should be used "with caution" because the page may change. Get items by text, for example `page.getByText('orange')`, or filter list items by text. — [Playwright locators](https://playwright.dev/docs/locators)
- Playwright's generator allows `nth` only up to index 5 and prefers a unique-ancestor chain (`parent >> target`, ancestor matching at most 5 elements). `kNthScore = 10000` is about 50× worse than role+name. — [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts)
- Positional locators measure worst. In the Similo study, absolute XPath failed for 79% of elements and ID-relative XPath for 59%. In the Robula+ paper's motivating example, every absolute locator broke when `tr[3]` became `tr[4]`. — [Similo paper](https://arxiv.org/pdf/2208.00677); [Robula+ paper](https://sepl.dibris.unige.it/publications/2016-leotta-JSEP.pdf)
- Chrome Recorder uses `tag:nth-of-type(n)` only when tag, input type, and a sibling-unique class all fail, and marks it unstable. — [CSSSelector.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/selectors/CSSSelector.ts)
- APG: a carousel container is `region` or `group` with `aria-roledescription="carousel"` and a label. Slide picker buttons are named after their slide, and previous/next controls are native buttons. Positional slide labels are a fallback only. — [APG Carousel pattern](https://www.w3.org/WAI/ARIA/apg/patterns/carousel/)
- Swiper Virtual Slides "keep just required amount of slides in DOM". Since v9, slides originally rendered in the DOM are removed, cached, and reinserted only when needed. `addSlidesBefore` and `addSlidesAfter` default to 0, and `cache` defaults to true. Lazy images use `loading="lazy"` with an optional `swiper-lazy-preloader`. Visibility classes are `swiper-slide-active` and `swiper-slide-visible`, the latter only with `watchSlidesProgress: true`. — [Swiper API](https://swiperjs.com/swiper-api)
- Swiper loop mode exposes `loopAddBlankSlides` and `loopAdditionalSlides`, which change which slide nodes exist and in what order. The fetched docs do not detail the duplication or reordering mechanics. — [Swiper API](https://swiperjs.com/swiper-api)
- Playwright actionability checks before click are Visible, Stable, Receives Events (the element "is the hit target of the pointer event at the action point"), Enabled, and Not Inert. Actions auto-wait for these and fail with `TimeoutError`. The docs do not describe a scroll-to-find step for elements not yet in the DOM. — [Playwright actionability](https://playwright.dev/docs/actionability)
- Mobile frameworks have a built-in pattern for this. Maestro's `scrollUntilVisible` takes `element`, `direction` (default DOWN), `timeout` (default 20000 ms), `speed` (default 40), `visibilityPercentage` (default 100), and `centerElement` (default false). — [Maestro scrollUntilVisible](https://docs.maestro.dev/api-reference/commands/scrolluntilvisible)

### Inferences
- Recommended locator shape for a carousel item, in order of preference:
  1. `container ⟶ item-by-content`, for example `role=region|group[roledescription=carousel]` or the nearest Swiper root, then `role=link[name~="<product name>"]`, `img[alt=…]`, or a link `href` path without query string.
  2. `item-by-content` alone, if it is unique on the page.
  3. A container plus `data-*` item id (`data-product-id`, `data-swiper-slide-index` in loop mode), if present and not generated.
  4. Container plus index, as the last and weak fallback.
  This mirrors Playwright's `filter({ has })` composition and its unique-ancestor chaining.
- Record one step as intent plus prerequisites, not as a raw click. For a lazily rendered or virtual Swiper card:
  - Store a "reveal" strategy: which control advances the carousel (next button by role and name, or swipe direction and distance from the recorded gesture) and the slide's recorded index.
  - At replay, first try the content locator. If it is absent, advance with bounded retries until it resolves, Maestro-style. The bound is the recorded `slidesLength`, or a timeout.
  - Then require Playwright-style hit-target confirmation at the anchor point before acting.
  - Snapping the recorded swipe distance to the next slide is safer than replaying raw coordinates, since `longSwipesRatio` decides whether a swipe commits.
- Positional names from Swiper (`n / N`) and `:nth-of-type` under `#main-contents > section > div > …` share one failure mode: each new slide, banner, or A/B block shifts them. They should be stored as hints for the similarity tier (Q2), not as standalone locators.
- With loop mode or virtual slides, the same logical card may exist zero, one, or two times in the DOM (clones). Uniqueness checks should be scoped to visible, hit-testable candidates, or use the active and visible slide classes, before counting duplicates as ambiguity.

### Gaps
- I did not verify the current Swiper loop-mode DOM mechanics: whether v11/v12 still clones slides or only reorders them, and how `data-swiper-slide-index` is maintained.
- I found no academic measurement of locator robustness specific to carousels or virtualized lists.

## Q5. Which signals to capture at record time for replay-time re-identification

### Takeaway
Capture a rich fingerprint once, but generate only a few strict locators from it. The research converges on these features:
- accessible role and spec-correct accessible name
- visible text (normalized and truncated)
- `aria-label`, `name`, `type`, `alt`, `placeholder`, `title`
- test-id and data attributes
- id, flagged when it looks generated
- neighbor or nearby text and the nearest labeled ancestor container
- bounding box (location, area, shape) and the fractional anchor point
- a minimal unique CSS path and a Robula-style relative XPath, as low-weight features

Ringer adds computed style and parent, child, and sibling features, and found that broad features with uniform weights generalize best.

### Cited Findings
- Similo's 14 features with weights are listed in Q2. Location contributes 0 beyond 100 px. Only visible elements are candidates. — [Similo paper](https://arxiv.org/pdf/2208.00677)
- Most predictive in optimized models: `name`, `type`, `aria-label`, location, visible text, neighbor text, and attributes. `class` and `is_button` were weak. Stability was 96% for `type` and 82% for `aria-label`. — [Kluge & Stocco 2025](https://arxiv.org/html/2505.16424v1)
- Ringer's feature set: node attributes, `getBoundingClientRect`, `getComputedStyle`, text portions, XPath and XPath-like expressions, and parent, child, and sibling features, all with uniform weights. — [Ringer paper](https://microsoft.com/en-us/research/wp-content/uploads/2016/12/oopsla16-web.pdf)
- COLOR's 19 properties and WATER's 10 properties include image or visual hashes, coordinates, size, clickable, visible, and z-index. Similo deliberately left out screenshots for speed. — [Similo paper](https://arxiv.org/pdf/2208.00677)
- Robula+ treats `src`, `href`, `onclick`/`onload`, `tabindex`, `width`/`height`/`size`/`maxlength`, and `style` as too fragile for locators. — [Robula+ paper](https://sepl.dibris.unige.it/publications/2016-leotta-JSEP.pdf)
- Tool-side signals:
  - Chrome Recorder stores the click offset relative to the element (`offsetX`/`offsetY`) and `deviceType`.
  - Playwright stores test-id, role+name, placeholder, label, alt, text, and title in score order, plus ancestor context for chaining.
  — [util.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/util.ts); [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts)
- Text normalization in practice:
  - Playwright caps exact text at 80 characters, offers 30-character word-boundary alternatives, and strips leading or trailing numbers, which helps with counters and prices.
  - Chrome caps text selectors at 64 characters and uses the shortest unique prefix of at least 12.
  — [selectorGenerator.ts](https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/selectorGenerator.ts); [TextSelector.ts](https://raw.githubusercontent.com/ChromeDevTools/devtools-frontend/main/front_end/panels/recorder/injected/selectors/TextSelector.ts)
- ego-recorder's `describe()` captures `tag`, `role`, `name`, `label`, `text`, `id`, `name_attr`, `input_type`, `autocomplete`, `placeholder`, `testid`, `css`, `frame_url`, and per-locator uniqueness flags. The anchor holds `x`, `y`, `fx`, and `fy`. It does not capture bounding box size, neighbor text, ancestor or container identity, `href`, `alt`, `aria-label` as a separate field, `class`, `title`, visibility or hit-test state, or the raw target versus the retargeted target. — [content.ts](file:///Users/hj/study/hj-agent-tools/external/chrome-extensions/ego-recorder/extension/src/content.ts)

### Inferences
- Suggested fingerprint for each action, stored alongside the ordered locators:
  - `role`, plus spec accname computed through CDP or a conformant library
  - `text` (normalized, at most 80 characters, numbers stripped as an alternative)
  - `aria-label`, `title`, `alt`, `placeholder`, `name`, `type`, `href` path without query, `testid`, and other `data-*` attributes
  - `id` with an `is_generated` flag
  - `tag`, and `class` tokens with hashed-looking ones removed, at low weight
  - `rect` (x, y, w, h in viewport and document coordinates, plus scroll offset)
  - `anchor` (`fx`, `fy`)
  - `neighbor_text`: words from visible elements within a radius, or siblings and parent label
  - `container`: nearest ancestor with a landmark, list, carousel role, or a test-id, with its own role, name, and selector
  - `index_in_container` and `container_size` for list or slide position, as hints only
  - `raw_target` summary: tag, role, alt, text
  - a minimal unique CSS path (Chrome `findMinMax` style)
  - a relative XPath (Robula+ order)
  - a post-condition (URL change, new element role and name, slide index change)
- Replay order: try strict locators (test-id, role+name, container-scoped content, id or name). Accept only a unique, visible, hit-testable result whose fingerprint agrees above a floor. If none qualifies, run Similo-style scoring over visible candidates of a compatible role, and require a margin between the top two. Then verify the post-condition. This keeps the fast path cheap and turns silent wrong clicks into explicit, explainable failures.
- Because backward compatibility is not required, the recording format can drop the full positional `css` as a first-class locator. It can stay as a low-weight similarity feature.

### Gaps
- I found no published weight set tuned for e-commerce or mobile-emulated pages, and no Korean-language sites in the benchmarks. Weight transfer to the target sites is untested.
- I found no source measuring the value of computed style or visual hashes against cost for in-extension recording at scale. Ringer used computed style but did not report a per-feature ablation in the sections read.
