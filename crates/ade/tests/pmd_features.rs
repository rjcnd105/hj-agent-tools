use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn ade(store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ade"))
        .arg("--store")
        .arg(store)
        .args(args)
        .output()
        .expect("run ade")
}

fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "ade failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn rich_table_formulas_check_and_recalc_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let report = dir.path().join("invoice.ade.md");
    let broken = "\
# 클라우드 비용 계산을 수식으로 검증한다
goal: 월별 인프라 비용 합계 오류를 자동으로 잡는다
> 소계와 부가세 계산을 수식으로 고정했다.
status: info
ask: none
risk: none
gaps: none

## 월별 비용 내역을 수식으로 확인한다
::table title=\"월별 비용\" header-columns=1
@col name=item
@col name=qty type=number
@col name=price type=number decimals=2 unit=KRW
@col name=net type=number decimals=2 unit=KRW is=\"qty * price\"
| 항목 | 수량 | 단가 | 금액 |
|:-----|-----:|-----:|-----:|
| 웹 서버 | 4 | 120.00 | 999.00 |
| 캐시 노드 | 2 | 350.50 | 701.00 |
| 소계 | < | < | 0.00 | {name=subtotal is=\"sum(above)\"}
| 부가세 10% | < | < | 0.00 | {name=vat is=\"round(subtotal * 0.10, 2)\"}
| 총액 | < | < | 0.00 | {name=total is=\"subtotal + vat\"}
부가세 포함 월간 추정 비용.
::

## 출처
- 내부 청구서 기록
";
    fs::write(&report, broken).unwrap();

    // `ade check` rejects wrong formula values.
    let bad = ade(&store, &["check", report.to_str().unwrap()]);
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("wrong-value"), "{stderr}");
    assert!(stderr.contains("480.00"), "{stderr}");

    // `ade recalc --in-place` fixes chained formulas (qty*price -> subtotal -> vat -> total).
    ok(ade(&store, &["recalc", "--in-place", report.to_str().unwrap()]));
    let fixed = fs::read_to_string(&report).unwrap();
    assert!(fixed.contains("480.00"), "{fixed}");
    assert!(fixed.contains("1181.00"), "{fixed}");
    assert!(fixed.contains("118.10"), "{fixed}");
    assert!(fixed.contains("1299.10"), "{fixed}");

    // Now `ade check` and `ade publish` succeed and serialize verified formulas + spans.
    ok(ade(&store, &["check", report.to_str().unwrap()]));
    let id = ok(ade(&store, &["publish", report.to_str().unwrap()]))
        .trim()
        .to_owned();
    let view: Value = serde_json::from_str(&ok(ade(&store, &["view", "--json", &id]))).unwrap();
    let block = &view["sections"][0]["blocks"][0];
    assert_eq!(block["kind"], "table");
    assert_eq!(block["header_columns"], 1);
    assert_eq!(block["verified_formulas"], 5);
    assert_eq!(block["rows"][2]["cells"][0]["colspan"], 3);
    assert_eq!(block["rows"][2]["cells"][1]["covered"], true);
    assert_eq!(block["rows"][4]["cells"][3]["formula"], "subtotal + vat");
}

#[test]
fn table_rejects_invalid_cell_spans() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let report = dir.path().join("bad-span.ade.md");
    fs::write(
        &report,
        "\
# 잘못된 셀 병합은 차단한다
goal: 표 병합 규칙을 검증한다
> 첫 열 병합과 비직사각형 병합은 오류로 막는다.
status: info
ask: none
risk: none
gaps: none

## 병합 오류 예시
::table
| 항목 | A | B |
|:---|---:|---:|
| < | 1 | 2 |
| 정상 | ^ | 3 |
::
",
    )
    .unwrap();
    let out = ade(&store, &["check", report.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("bad-table"), "{stderr}");
}

#[test]
fn inline_mark_spans_and_quote_highlight_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let report = dir.path().join("marks.ade.md");
    fs::write(
        &report,
        "\
# 인라인 마크와 구절 하이라이트를 검증한다
goal: 핵심 수치와 추정치를 문장 안에서 구분한다
> 응답 지연은 :mark[180ms로 줄어]{ok} 목표를 채웠다.
status: info
ask: none
risk: none
gaps: none

## 핵심 수치와 추정치를 구분해 기록한다
캐시 적중률은 :mark[94.2%]로 실측됐고, 월 비용은 :mark[약 20% 절감]{est}할 것으로 보인다. 병목 원인은 :mark[연결 풀 고갈]{warn}이었다.
",
    )
    .unwrap();

    ok(ade(&store, &["check", report.to_str().unwrap()]));
    let id = ok(ade(&store, &["publish", report.to_str().unwrap()]))
        .trim()
        .to_owned();
    let view: Value = serde_json::from_str(&ok(ade(&store, &["view", "--json", &id]))).unwrap();
    let prose = &view["sections"][0]["blocks"][0];
    let md = prose["md"].as_str().unwrap();
    assert!(!md.contains(":mark["), "{md}");
    assert!(md.contains("94.2%"));
    assert!(md.contains("약 20% 절감"));
    assert!(md.contains("연결 풀 고갈"));
    let marks = prose["marks"].as_array().unwrap();
    assert!(marks.iter().any(|m| m[2] == "hl"), "{marks:?}");
    assert!(marks.iter().any(|m| m[2] == "추정"), "{marks:?}");
    assert!(marks.iter().any(|m| m[2] == "!"), "{marks:?}");

    // Add a quote-only highlight without --start/--end or --body.
    let block_id = prose["id"].as_str().unwrap();
    let hl_id = ok(ade(
        &store,
        &[
            "comment",
            "add",
            "--version=1",
            &format!("--block={block_id}"),
            "--quote=94.2%로 실측됐고",
            "--highlight",
            "--",
            &id,
        ],
    ));
    assert!(!hl_id.trim().is_empty());

    // Highlights do not inflate open_pins or agent-facing open comments.
    let after: Value = serde_json::from_str(&ok(ade(&store, &["view", "--json", &id]))).unwrap();
    assert_eq!(after["pins"].as_array().unwrap().len(), 1);
    assert_eq!(after["pins"][0]["kind"], "highlight");
    assert_eq!(after["pins"][0]["body"], "");
    assert_eq!(after["pins"][0]["location"]["quote"], "94.2%로 실측됐고");
    let open_for_agent = ok(ade(&store, &["comments", "--open", &id]));
    assert!(open_for_agent.trim().is_empty(), "{open_for_agent}");
}

#[test]
fn immutable_form_fill_and_submit_preserve_version() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let report = dir.path().join("vote.ade.md");
    fs::write(
        &report,
        "\
# 보고서 스타일 투표를 진행한다
goal: 읽기 편한 보고서 형식을 고른다
> 세 가지 안 중 하나를 골라 투표하면 본문 변경 없이 저장된다.
status: needs-decision
ask: 보고서 디자인 안 선택 (1분)
risk: none
gaps: none

## 선호하는 보고서 구성을 선택한다
::form title=\"스타일 투표\" submit=\"투표 저장\"
choice layout | 가장 읽기 편한 안은? | A: 밀도형 — 요약과 수식표 중심 | B: 서사형 — 흐름과 하이라이트 중심
check features | 마음에 든 기능 (복수 선택) | formula: 표 수식 검증 | mark: 인라인 마크 | highlight: 구절 형광펜
field note | 추가 의견 | 개선하고 싶은 점을 적어 주세요
::
",
    )
    .unwrap();

    ok(ade(&store, &["check", report.to_str().unwrap()]));
    let id = ok(ade(&store, &["publish", report.to_str().unwrap()]))
        .trim()
        .to_owned();

    // Reject invalid choice value.
    let bad = ade(&store, &["fill", &id, "layout=Z"]);
    assert!(!bad.status.success());

    // Fill and submit valid answers; version remains 1.
    let filled: Value = serde_json::from_str(&ok(ade(
        &store,
        &[
            "fill",
            "--submit",
            "--json",
            &id,
            "layout=A",
            "features=formula,mark",
            "note=표가 깔끔하다",
        ],
    )))
    .unwrap();
    assert_eq!(filled["answers"]["layout"], "A");
    assert_eq!(filled["answers"]["features"], serde_json::json!(["formula", "mark"]));
    assert_eq!(filled["answers"]["note"], "표가 깔끔하다");
    assert!(filled["submitted_ms"].is_number());

    let view: Value = serde_json::from_str(&ok(ade(&store, &["view", "--json", &id]))).unwrap();
    assert_eq!(view["version"], 1);
    assert_eq!(view["form"]["answers"]["layout"], "A");
    assert_eq!(view["sections"][0]["blocks"][0]["kind"], "form");
}

#[test]
fn inline_and_cli_named_assets_bundle_and_tidy_normalizes_markdown() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let ext_svg = dir.path().join("external.svg");
    fs::write(
        &ext_svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 120 40\"><rect width=\"120\" height=\"40\" fill=\"#2e6e5a\"/></svg>",
    )
    .unwrap();

    let messy = dir.path().join("messy.ade.md");
    fs::write(
        &messy,
        "# 자산 번들링과 tidy를 검증한다   \r\n\
goal: SVG 내장 자산과 마크다운 정규화를 확인한다\r\n\
> 내장 자산과 외부 번들 자산이 모두 정상 저장된다.\r\n\
status: info\r\n\
ask: none\r\n\
risk: none\r\n\
gaps: none\r\n\
\r\n\r\n\r\n\
##  차트와 표를 함께 확인한다\r\n\
* 첫 번째 ** 강조 ** 항목\r\n\
+ 두 번째 항목\r\n\
\r\n\
| 항목 | 값 | 비고 |\r\n\
|---|---|\r\n\
| 지연 | 12ms |\r\n\
\r\n\
![내장 차트](asset:inline-chart)\r\n\
\r\n\
![외부 번들 차트](asset:ext-chart)\r\n\
\r\n\
::asset id=inline-chart type=svg\r\n\
<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 200 60\"><rect width=\"200\" height=\"60\" fill=\"#1a4f8b\"/></svg>\r\n\
::\r\n",
    )
    .unwrap();

    ok(ade(&store, &["tidy", "--in-place", messy.to_str().unwrap()]));
    let cleaned = fs::read_to_string(&messy).unwrap();
    assert!(!cleaned.contains('\r'));
    assert!(cleaned.contains("## 차트와 표를 함께 확인한다"));
    assert!(cleaned.contains("- 첫 번째 ** 강조 ** 항목"));
    assert!(cleaned.contains("- 두 번째 항목"));
    assert!(cleaned.contains("| --- | --- | --- |"));
    assert!(cleaned.contains("| 지연 | 12ms |  |"));

    let asset_arg = format!("ext-chart={}", ext_svg.display());
    ok(ade(
        &store,
        &["check", "--asset", &asset_arg, messy.to_str().unwrap()],
    ));
    let id = ok(ade(
        &store,
        &["publish", "--asset", &asset_arg, messy.to_str().unwrap()],
    ))
    .trim()
    .to_owned();

    // Remove the external source file to prove the bundled asset survives independently.
    fs::remove_file(&ext_svg).unwrap();
    let cache = dir.path().join("cache");
    let view: Value = serde_json::from_str(&ok(ade(
        &store,
        &["view", "--json", "--cache", cache.to_str().unwrap(), &id],
    )))
    .unwrap();
    let imgs: Vec<_> = view["sections"][0]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["kind"] == "image")
        .collect();
    assert_eq!(imgs.len(), 2);
    assert!(imgs[0]["src"].as_str().unwrap().ends_with(".svg"));
    assert!(imgs[1]["src"].as_str().unwrap().ends_with(".svg"));
}

#[test]
fn astra_review_regressions_recalc_safety_tidy_and_form_integrity() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");

    // 1. `ade recalc` must NEVER touch `::table` examples inside fenced code blocks,
    //    and row formulas must NEVER overwrite right-aligned text columns with 0.
    let fenced = dir.path().join("fenced.ade.md");
    fs::write(
        &fenced,
        "\
# 코드 예제와 우측 정렬 텍스트 열을 보호한다
goal: recalc가 코드 블록과 텍스트 열을 건드리지 않게 한다
> 코드 블록 내부 예제는 그대로 두고 숫자 열만 합산한다.
status: info
ask: none
risk: none
gaps: none

## 실제 표와 코드 예제를 함께 둔다
::table
| 항목 | 금액 |
|-----:|-----:|
| 사과 | 100 |
| 배 | 200 |
| 합계 | 999 | {is=\"sum(above)\"}
::

```markdown
::table
@col name=x type=number is=\"1 + 1\"
| X |
|---|
| 9 |
::
```
",
    )
    .unwrap();
    ok(ade(&store, &["recalc", "--in-place", fenced.to_str().unwrap()]));
    let after = fs::read_to_string(&fenced).unwrap();
    assert!(after.contains("| 합계 | 300 |"), "text label preserved and total fixed: {after}");
    assert!(after.contains("| 9 |"), "fenced code example untouched: {after}");

    // 2. Circular formula returns an error instead of arbitrary value.
    let cyclic = dir.path().join("cyclic.ade.md");
    fs::write(
        &cyclic,
        "\
# 순환 수식은 오류로 막는다
goal: 비수렴 수식을 감지한다
> 순환 수식은 recalc 실패를 반환한다.
status: info
ask: none
risk: none
gaps: none

## 순환 예시
::table
@col name=x type=number is=\"x + 1\"
| X |
|--:|
| 0 |
::
",
    )
    .unwrap();
    let cyc_out = ade(&store, &["recalc", cyclic.to_str().unwrap()]);
    assert!(!cyc_out.status.success());

    // 3. `round(1000000000, 9)` succeeds without intermediate overflow.
    let big_round = dir.path().join("round.ade.md");
    fs::write(
        &big_round,
        "\
# 큰 정수 반올림도 안전하게 계산한다
goal: round(1000000000, 9) 오버플로를 방지한다
> 정수와 소수를 분리해 계산하면 정확히 일치한다.
status: info
ask: none
risk: none
gaps: none

## 큰 정수 반올림 확인
::table
@col name=v type=number
@col name=r type=number is=\"round(v, 9)\"
| 입력 | 결과 |
|-----:|-----:|
| 1000000000 | 1000000000 |
::
",
    )
    .unwrap();
    ok(ade(&store, &["check", big_round.to_str().unwrap()]));

    // 4. `ade tidy` preserves `**A** and **B**`, 2-space hard breaks, and `* * *`.
    let tidy_file = dir.path().join("tidy-safe.ade.md");
    fs::write(
        &tidy_file,
        "**매출** 및 **비용**  \n* * *\n    * indented code\n",
    )
    .unwrap();
    let tidied = ok(ade(&store, &["tidy", tidy_file.to_str().unwrap()]));
    assert!(tidied.contains("**매출** 및 **비용**  \n"), "{tidied:?}");
    assert!(tidied.contains("* * *\n"), "{tidied:?}");
    assert!(tidied.contains("    * indented code\n"), "{tidied:?}");

    // 5. Inline code `:mark[` must never swallow a subsequent real `:mark[...]`.
    let code_mark = dir.path().join("code-mark.ade.md");
    fs::write(
        &code_mark,
        "\
# 코드 경계 바깥 마크가 정상 파싱된다
goal: 코드 안 마크 문자가 밖 마크를 삼키지 않게 한다
> 코드 안의 `:mark[` 뒤의 :mark[정상 강조]가 살아 있어야 한다.
status: info
ask: none
risk: none
gaps: none

## 코드와 마크를 한 줄에 둔다
예시 문법 `:mark[` 뒤에 오는 :mark[실제 강조]{ok}를 확인한다.
",
    )
    .unwrap();
    let cm_id = ok(ade(&store, &["publish", code_mark.to_str().unwrap()]))
        .trim()
        .to_owned();
    let cm_view: Value = serde_json::from_str(&ok(ade(&store, &["view", "--json", &cm_id]))).unwrap();
    let md = cm_view["sections"][0]["blocks"][0]["md"].as_str().unwrap();
    assert!(md.contains("`:mark[`"), "{md}");
    assert!(md.contains("실제 강조") && !md.contains(":mark[실제"), "{md}");

    // 6. Corrupted `form.json` refuses to overwrite, submit requires choice, edit clears submitted_ms.
    let form_doc = dir.path().join("form-safe.ade.md");
    fs::write(
        &form_doc,
        "\
# 폼 무결성 검증
goal: 손상된 응답 파일 보호와 필수 선택 검증
> 손상된 form.json을 덮어쓰지 않고 필수 선택을 강제한다.
status: needs-decision
ask: 선택 완료 (1분)
risk: none
gaps: none

## 선택 폼
::form title=\"투표\"
choice pick | 선택지 | A: 안 A | B: 안 B
field memo | 메모 | 선택 입력
::
",
    )
    .unwrap();
    let fid = ok(ade(&store, &["publish", form_doc.to_str().unwrap()]))
        .trim()
        .to_owned();
    // Cannot submit without answering required choice `pick`.
    let missing_choice = ade(&store, &["fill", "--submit", &fid, "memo=메모만"]);
    assert!(!missing_choice.status.success());

    // Submit with choice, then edit without --submit -> submitted_ms clears.
    let sub: Value = serde_json::from_str(&ok(ade(&store, &["fill", "--submit", "--json", &fid, "pick=A"]))).unwrap();
    assert!(sub["submitted_ms"].is_number());
    let edited: Value = serde_json::from_str(&ok(ade(&store, &["fill", "--json", &fid, "pick=B"]))).unwrap();
    assert!(edited["submitted_ms"].is_null());

    // Corrupt form.json -> fill MUST fail rather than silently wiping answers!
    let form_json = store.join("a").join(&fid).join("form.json");
    fs::write(&form_json, "{not-valid-json").unwrap();
    let corrupt_fill = ade(&store, &["fill", &fid, "pick=A"]);
    assert!(!corrupt_fill.status.success());
    assert_eq!(fs::read_to_string(&form_json).unwrap(), "{not-valid-json");

    // 7. Self-cycles (`x=x`, `x=x/2`) and date-column references are rejected statically.
    let self_cycle = dir.path().join("self-cycle.ade.md");
    fs::write(
        &self_cycle,
        "\
# 자기 순환과 날짜 열 참조 차단
goal: x=x와 날짜 열 참조를 막는다
> 정적 순환 검출이 오류를 반환한다.
status: info
ask: none
risk: none
gaps: none

## 순환과 날짜 참조
::table
@col name=d type=date
@col name=x type=number is=\"x\"
@col name=y type=number is=\"d\"
| 날짜 | X | Y |
|:-----|--:|--:|
| 2026-12-01 | 42 | 1 |
::
",
    )
    .unwrap();
    let sc_out = ade(&store, &["check", self_cycle.to_str().unwrap()]);
    assert!(!sc_out.status.success());
    let sc_err = String::from_utf8_lossy(&sc_out.stderr);
    assert!(sc_err.contains("circular reference"), "{sc_err}");
    assert!(sc_err.contains("non-numeric column"), "{sc_err}");

    // 8. Upstream stale `0` cell recovers in `ade recalc` even when downstream divides by it.
    let chain = dir.path().join("chain.ade.md");
    fs::write(
        &chain,
        "\
# 선행 수식이 0이어도 연쇄 재계산으로 복구한다
goal: 의존 순서대로 재계산한다
> 상류 수식이 먼저 갱신되어 0 나눗셈이 풀린다.
status: info
ask: none
risk: none
gaps: none

## 연쇄 수식 복구
::table
@col name=a type=number
@col name=b type=number is=\"a + 4\"
@col name=c type=number is=\"100 / b\"
| A | B | C |
|--:|--:|--:|
| 6 | 0 | 0 |
::
",
    )
    .unwrap();
    ok(ade(&store, &["recalc", "--in-place", chain.to_str().unwrap()]));
    let chain_after = fs::read_to_string(&chain).unwrap();
    assert!(chain_after.contains("| 6 | 10 | 10 |"), "{chain_after}");
    ok(ade(&store, &["check", chain.to_str().unwrap()]));
}

#[test]
fn header_anchors_support_phrase_pins_highlights_and_reanchoring() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let report = dir.path().join("header-pin.ade.md");
    fs::write(
        &report,
        "\
# 주문 조회 API 지연 개선안 비교
goal: p95 200ms 이하로 낮춘다
> 두 안 모두 복합 인덱스를 포함하며, :mark[Redis 읽기 캐시 추가 여부]가 월 $211.20 순증 비용의 갈림길이다.
status: needs-decision
ask: 두 개선안 중 하나 선택
risk: 무효화 훅 누락 시 최대 30초 지연
gaps: none

## 핵심 근거
본문 설명 한 줄.
",
    )
    .unwrap();
    let id = ok(ade(&store, &["publish", report.to_str().unwrap()]))
        .trim()
        .to_owned();

    // 1. Quote-only pin on `head:verdict` computes exact UTF-16 range (after `:mark[...]` stripping).
    let pin_id = ok(ade(
        &store,
        &[
            "comment",
            "add",
            "--version=1",
            "--block=head:verdict",
            "--quote=순증 비용의 갈림길이다",
            "--body=순증 비용이 정확히 어떤 의미인가요?",
            "--",
            &id,
        ],
    ))
    .trim()
    .to_owned();

    // 2. Highlight on `head:risk` also works without disturbing open pin count.
    ok(ade(
        &store,
        &[
            "comment",
            "add",
            "--version=1",
            "--block=head:risk",
            "--quote=최대 30초 지연",
            "--highlight",
            "--",
            &id,
        ],
    ));

    // 3. `ade view` returns both header pins placed (not outdated) with valid UTF-16 ranges matching `head.*.t`.
    let view: serde_json::Value = serde_json::from_str(&ok(ade(&store, &["view", "--", &id]))).unwrap();
    let verdict_t = view["head"]["verdict"]["t"].as_str().unwrap();
    let pins = view["pins"].as_array().unwrap();
    assert_eq!(pins.len(), 2);
    let vp = &pins[0];
    assert_eq!(vp["outdated"], false);
    assert_eq!(vp["location"]["block"], "head:verdict");
    assert_eq!(vp["location"]["quote"], "순증 비용의 갈림길이다");
    let start = vp["location"]["range"]["start"].as_u64().unwrap() as usize;
    let end = vp["location"]["range"]["end"].as_u64().unwrap() as usize;
    let u16s: Vec<u16> = verdict_t.encode_utf16().collect();
    assert_eq!(String::from_utf16(&u16s[start..end]).unwrap(), "순증 비용의 갈림길이다");

    // 4. `for-agent` formats header context cleanly without emitting invalid `ade patch --block head:verdict`.
    let msg = ok(ade(&store, &["comment", "show", "--for-agent", "--", &pin_id]));
    assert!(msg.contains("Header: 결론 (head:verdict)"), "{msg}");
    assert!(msg.contains("At: \"순증 비용의 갈림길이다\""), "{msg}");
    assert!(msg.contains("순증 비용이 정확히 어떤 의미인가요?"), "{msg}");
    assert!(!msg.contains("ade patch --block head:verdict"), "{msg}");

    // 5. Re-anchoring: edit an earlier phrase in `verdict` and republish -> pin re-anchors cleanly!
    fs::write(
        &report,
        "\
# 주문 조회 API 지연 개선안 비교
goal: p95 200ms 이하로 낮춘다
> 복합 인덱스(10분 배포)는 공통이며, :mark[Redis 읽기 캐시 추가 여부]가 월 $211.20 순증 비용의 갈림길이다.
status: needs-decision
ask: none
risk: 무효화 훅 누락 시 최대 30초 지연
gaps: none

## 핵심 근거
본문 설명 한 줄.
",
    )
    .unwrap();
    ok(ade(&store, &["publish", "--id", &id, report.to_str().unwrap()]));
    let view2: serde_json::Value = serde_json::from_str(&ok(ade(&store, &["view", "--", &id]))).unwrap();
    let vp2 = &view2["pins"][0];
    assert_eq!(vp2["outdated"], false);
    let verdict_t2 = view2["head"]["verdict"]["t"].as_str().unwrap();
    let start2 = vp2["location"]["range"]["start"].as_u64().unwrap() as usize;
    let end2 = vp2["location"]["range"]["end"].as_u64().unwrap() as usize;
    let u16s2: Vec<u16> = verdict_t2.encode_utf16().collect();
    assert_eq!(String::from_utf16(&u16s2[start2..end2]).unwrap(), "순증 비용의 갈림길이다");

    // 6. Reject `--row` on header anchors and reject `head:ask` when `ask: none`.
    assert!(!ade(&store, &["comment", "add", "--block=head:verdict", "--row=0", "--body=x", "--", &id]).status.success());
    assert!(!ade(&store, &["comment", "add", "--block=head:ask", "--body=x", "--", &id]).status.success());
}

#[test]
fn decision_impact_sublines_parse_and_serialize_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let report = dir.path().join("decision-impact.ade.md");
    fs::write(
        &report,
        "\
# 캐시 도입 여부를 결정한다
goal: 응답 속도와 비용 사이에서 방향을 정한다
> 캐시 도입 여부에 따라 월 비용과 응답 속도가 달라진다.
status: needs-decision
ask: 두 안 중 하나 선택
risk: 무효화 훅 누락 시 30초 지연
gaps: none

## 두 대안의 영향을 비교한다
::decision title=\"도입안 선택\" pick=\"Redis 캐시\"
어느 안으로 진행할까요?
- Redis 캐시 | 목표 충족, 월 $211.20 순증
  + 효과: 피크 응답 145ms 달성
  - 감수: 월 $211.20 추가 지출, 훅 누락 시 30초 지연
  > 선택 후: 캐시 계층과 무효화 훅 구현 후 부하 시험 (2일)
  ~ 되돌림: 읽기 플래그를 끄면 즉시 인덱스 단독으로 복귀
- DB 인덱스 단독 | 추가 비용 $0, 목표 초과
  + 효과: 추가 비용 $0, 반나절 배포
  - 감수: 피크 예측 340ms로 목표 초과
::
",
    )
    .unwrap();
    ok(ade(&store, &["check", report.to_str().unwrap()]));
    let id = ok(ade(&store, &["publish", report.to_str().unwrap()]))
        .trim()
        .to_owned();
    let view: serde_json::Value = serde_json::from_str(&ok(ade(&store, &["view", "--", &id]))).unwrap();
    let dec = &view["sections"][0]["blocks"][0];
    assert_eq!(dec["opts"][0]["gain"]["t"], "피크 응답 145ms 달성");
    assert_eq!(dec["opts"][0]["cost"]["t"], "월 $211.20 추가 지출, 훅 누락 시 30초 지연");
    assert_eq!(dec["opts"][0]["next"]["t"], "캐시 계층과 무효화 훅 구현 후 부하 시험 (2일)");
    assert_eq!(dec["opts"][0]["revert"]["t"], "읽기 플래그를 끄면 즉시 인덱스 단독으로 복귀");
    assert_eq!(dec["opts"][1]["gain"]["t"], "추가 비용 $0, 반나절 배포");
    assert!(dec["opts"][1].get("next").is_none());
}
