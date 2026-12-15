use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

const REPORT: &str = r#"# 주문 조회 개선안
> 지연을 줄일 방법을 정한다.
status: needs-decision
ask: 조회 방식을 선택해 주세요.
risk: none
gaps: none

## 조회 방식 선택
::decision pick="캐시" defer="12월 20일: 배포가 다음 주로 밀림"
주문 조회 지연을 어떤 방식으로 줄일까요?
- 캐시 | 조회 결과를 60초 보관
  + 효과: 조회 시간 감소
  - 감수: 최대 60초 지난 값
  > 선택 후: 키 설계 후 배포
  ~ 되돌림: 즉시 복구
- 인덱스 | 인덱스 추가
::

## 추가 정보
::form title="투표"
choice pick | 선택지 | A: 안 A | B: 안 B
field memo | 메모 | 선택 입력
::
"#;

struct Case {
    temp: tempfile::TempDir,
    root: PathBuf,
    id: String,
}

fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

impl Case {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let mut c = Self {
            temp,
            root,
            id: String::new(),
        };
        c.id = c.publish(REPORT);
        c
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ade"));
        cmd.env_remove("HC_TERMINAL_ID")
            .arg("--store")
            .arg(&self.root)
            .args(args);
        cmd
    }
    fn run(&self, args: &[&str]) -> String {
        ok(self.cmd(args).output().unwrap())
    }
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&ok(self.cmd(args).arg("--json").output().unwrap())).unwrap()
    }
    fn fail(&self, args: &[&str], message: &str) {
        let out = self.cmd(args).output().unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(message),
            "{args:?}: {error}"
        );
    }
    fn publish(&self, text: &str) -> String {
        let draft = self.temp.path().join("report.ade.md");
        fs::write(&draft, text).unwrap();
        ok(self.cmd(&["publish"]).arg(draft).output().unwrap())
    }
    fn dir(&self) -> PathBuf {
        self.root.join("a").join(&self.id)
    }
    fn view(&self) -> Value {
        self.json(&["view", &self.id])
    }
    fn cards(&self) -> Value {
        self.json(&["decision", "list", "--state", "all"])["cards"].take()
    }
    fn key_rev(&self) -> (String, String) {
        let card = &self.cards()[0];
        (
            card["key"]
                .as_str()
                .unwrap()
                .strip_prefix("ade:")
                .unwrap()
                .into(),
            card["rev"].as_str().unwrap().into(),
        )
    }
    fn answer(&self, args: &[&str]) -> Value {
        let (key, rev) = self.key_rev();
        let mut cmd = vec!["decision", "answer", &key, "--rev", &rev];
        cmd.extend_from_slice(args);
        self.json(&cmd)
    }
    fn status(&self, id: &str) -> Value {
        self.json(&["deliver", "status", id])
    }
    fn patch(&self, question: &str, second: &str) {
        let card = &self.cards()[0];
        let block = card["report"]["block"].as_str().unwrap();
        let version = card["report"]["version"].to_string();
        let path = self.temp.path().join("replace.md");
        fs::write(
            &path,
            format!("::decision\n{question}\n- 캐시 | 우선 적용\n- {second} | 이후 적용\n::\n"),
        )
        .unwrap();
        ok(self
            .cmd(&["patch", &self.id, "--block", block, "--version", &version])
            .arg(path)
            .output()
            .unwrap());
    }
    fn inactive(&self, id: &str) {
        assert_eq!(self.status(id)["comment"]["resolved"], true);
        let open = self.run(&["comments", &self.id, "--open"]);
        assert!(!open.lines().any(|line| line.starts_with(id)), "{open}");
        let message = self.run(&["comment", "show", id, "--for-agent"]);
        assert!(
            message.contains("실행하지")
                && !message.contains("작업하세요")
                && !message.contains("comment reply")
                && !message.contains("Change only"),
            "{message}"
        );
    }
    fn interrupt_before_resolve(&self) {
        let mut records: Vec<_> = fs::read_dir(self.dir().join("comments"))
            .unwrap()
            .map(|f| {
                let path = f.unwrap().path();
                let record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                (record["seq"].as_u64().unwrap(), record, path)
            })
            .collect();
        records.sort_by_key(|r| r.0);
        let (_, last, path) = records.pop().unwrap();
        assert_eq!(last["action"], "resolve");
        fs::remove_file(path).unwrap();
    }
}

fn check_shape(actual: &Value, fixture: &Value) {
    match fixture {
        Value::Object(fields) => {
            assert_eq!(actual.as_object().unwrap().len(), fields.len(), "{actual}");
            for (name, example) in fields {
                assert!(actual.get(name).is_some(), "missing {name}");
                if !actual[name].is_null() && !example.is_null() {
                    check_shape(&actual[name], example);
                }
            }
        }
        Value::Array(_) => assert!(actual.is_array()),
        _ => assert_eq!(
            std::mem::discriminant(actual),
            std::mem::discriminant(fixture),
            "{actual}"
        ),
    }
}

#[test]
fn simultaneous_answers_commit_one_pin_without_a_recipient() {
    let c = Case::new();
    let (key, rev) = c.key_rev();
    let mut children = Vec::new();
    for i in 0..8 {
        children.push(
            c.cmd(&[
                "decision",
                "answer",
                &key,
                "--rev",
                &rev,
                "--choice",
                &(i % 2).to_string(),
                "--json",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
        );
    }
    let replies: Vec<Value> = children
        .into_iter()
        .map(|child| serde_json::from_str(&ok(child.wait_with_output().unwrap())).unwrap())
        .collect();
    assert_eq!(replies.iter().filter(|r| r["already"] == false).count(), 1);
    let view = c.view();
    assert_eq!(view["pins"].as_array().unwrap().len(), 1);
    assert_eq!(view["decisions"], c.cards());
    let card = &view["decisions"][0];
    assert!(card["recipient"].is_null());
    assert_eq!(card["state"], "answered");
    for r in replies {
        assert_eq!(r["answer"], card["answer"]);
        assert_eq!(r["delivery_id"], view["pins"][0]["id"]);
    }
    assert_eq!(&c.json(&["decision", "get", &key]), card);
    assert_eq!(
        c.json(&["decision", "list", "--state", "answered"])["cards"],
        json!([card])
    );
    assert_eq!(
        c.json(&["decision", "list"])["cards"],
        json!([view["decisions"][1]])
    );
    assert_eq!(
        c.json(&["decision", "list", "--since-ms", "9999999999999"])["cards"],
        json!([])
    );
}

#[test]
fn only_exact_legacy_selection_is_an_answer_and_is_never_resent() {
    let c = Case::new();
    let cards = c.cards();
    let block = cards[0]["report"]["block"].as_str().unwrap();
    let pin = |body| {
        c.run(&[
            "comment",
            "add",
            &c.id,
            "--version",
            "1",
            "--block",
            block,
            "--row",
            "0",
            "--body",
            body,
        ])
    };
    pin("이 안의 근거는?");
    pin("이 안으로 결정합니다: 인덱스");
    assert_eq!(c.cards(), cards);
    let id = pin("이 안으로 결정합니다: 캐시");
    let answer = &c.cards()[0]["answer"];
    assert_eq!(answer["choice"], "0");
    assert_eq!(answer["delivery_id"], id);
    assert!(answer["delivery"].is_null());
    assert!(
        !c.run(&["comment", "show", &id, "--for-agent"])
            .contains("Change only this block")
    );
}

#[test]
fn old_revision_or_wrong_replace_fails_without_appending() {
    let c = Case::new();
    let (key, rev) = c.key_rev();
    let answer = |r: &str, id: &str| {
        c.fail(
            &[
                "decision",
                "answer",
                &key,
                "--rev",
                r,
                "--choice",
                "0",
                "--replace",
                id,
            ],
            "stale decision",
        )
    };
    answer(&rev, "missing");
    c.fail(
        &["decision", "answer", &key, "--rev", &rev],
        "--choice or --text",
    );
    c.fail(
        &["decision", "answer", &key, "--rev", &rev, "--choice", "2"],
        "unknown decision choice",
    );
    assert!(c.view()["pins"].as_array().unwrap().is_empty());
    let first = c.answer(&["--choice", "0", "--text", "단계별로 진행"]);
    let id = first["delivery_id"].as_str().unwrap();
    answer("stale", id);
    answer(&rev, "wrong");
    let message = c.run(&["comment", "show", id, "--for-agent"]);
    for phrase in [
        "Decision:",
        id,
        "조회 지연",
        "캐시",
        "메모: 단계별로 진행",
        "선택 후: 키 설계",
        "감수: 최대",
        "이미 처리",
        "문구 수정 요청이 아닙니다",
        "comment reply --resolve",
    ] {
        assert!(message.contains(phrase), "{phrase}: {message}");
    }
    assert!(!message.contains("Change only this block"));
    assert_eq!(fs::read_dir(c.dir().join("comments")).unwrap().count(), 1);
    c.run(&["comment", "reply", "--resolve", "--body", "완료", id]);
    assert_eq!(c.cards()[0]["state"], "done");
    let second = c.answer(&["--text", "다른 방안", "--replace", id]);
    assert_eq!(second["state"], "answered");
    let next = second["delivery_id"].as_str().unwrap();
    let message = c.run(&["comment", "show", next, "--for-agent"]);
    assert!(message.contains(id) && message.contains("직접 답변: 다른 방안"));
    answer(&rev, id);
    c.run(&["comment", "delete", next]);
    assert_eq!(c.cards()[0]["state"], "open");
}

#[test]
fn republish_matches_question_and_label_not_ordinal() {
    let c = Case::new();
    let (key, rev) = c.key_rev();
    let answer = c.answer(&["--choice", "1"]);
    let revised = REPORT.replace("인덱스 추가", "조회용 인덱스 추가");
    assert_eq!(c.publish(&revised), c.id);
    assert_ne!(c.key_rev().0, key);
    assert_eq!(c.cards()[0]["answer"], answer["answer"]);
    c.fail(
        &["decision", "answer", &key, "--rev", &rev, "--choice", "0"],
        "stale decision",
    );
    let reordered = revised
        .replace("- 인덱스 | 조회용 인덱스 추가\n", "")
        .replace("- 캐시 |", "- 인덱스 | 조회용 인덱스 추가\n- 캐시 |");
    c.publish(&reordered);
    assert_eq!(c.cards()[0]["answer"]["choice"], "0");
    assert_ne!(c.key_rev().1, rev);
    assert_eq!(c.view()["decisions"], c.cards());
    c.publish(&reordered.replace("어떤 방식으로", "어떻게"));
    assert_eq!(c.cards()[0]["state"], "open");
    assert_eq!(
        c.status(answer["delivery_id"].as_str().unwrap())["comment"]["resolved"],
        true
    );
    c.publish(&reordered.replace("인덱스", "다른 안"));
    assert_eq!(c.cards()[0]["state"], "open");
}

#[test]
fn patch_keeps_the_same_block_id_but_may_move_the_chosen_row() {
    let c = Case::new();
    let (key, rev) = c.key_rev();
    let answer = c.answer(&["--choice", "1"]);
    let block = key.split_once(':').unwrap().1;
    let patch = c.temp.path().join("replacement.md");
    fs::write(&patch, "::decision\n주문 조회 지연을 어떤 방식으로 줄일까요?\n- 인덱스 | 먼저 적용\n- 캐시 | 나중에 적용\n::\n").unwrap();
    ok(c.cmd(&["patch", &c.id, "--block", block, "--version", "1"])
        .arg(patch)
        .output()
        .unwrap());
    assert_eq!(c.key_rev().0, key);
    assert_ne!(c.key_rev().1, rev);
    let card = &c.cards()[0];
    assert_eq!(card["answer"]["choice"], "0");
    assert_eq!(card["answer"]["delivery_id"], answer["delivery_id"]);
    c.fail(
        &["decision", "answer", &key, "--rev", &rev, "--choice", "1"],
        "stale decision",
    );
}

#[test]
fn legacy_row_cannot_answer_a_different_question_with_the_same_option() {
    let c = Case::new();
    let block = &c.cards()[0]["report"]["block"];
    let id = c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        block.as_str().unwrap(),
        "--version",
        "1",
        "--row",
        "0",
        "--body",
        "이 안으로 결정합니다: 캐시",
    ]);
    assert_eq!(c.cards()[0]["state"], "answered");
    c.patch("어떤 기능을 삭제할까요?", "인덱스");
    assert_eq!(c.cards()[0]["state"], "open");
    c.inactive(&id);
    c.fail(&["deliver", "claim", &id], "comment already sent:");
    c.patch("주문 조회 지연을 어떤 방식으로 줄일까요?", "인덱스");
    assert_eq!(c.cards()[0]["answer"]["delivery_id"], id);
    fs::remove_file(c.dir().join("v/1/report.ade.md")).unwrap();
    fs::remove_file(c.root.join(".local/inbox.json")).unwrap();
    assert_eq!(c.cards()[0]["state"], "open");
    c.inactive(&id);
}

#[test]
fn only_the_winning_legacy_id_is_current_and_replacing_it_retires_both() {
    let c = Case::new();
    let block = &c.cards()[0]["report"]["block"];
    let pin = |row, body| {
        c.run(&[
            "comment",
            "add",
            &c.id,
            "--block",
            block.as_str().unwrap(),
            "--version",
            "1",
            "--row",
            row,
            "--body",
            body,
        ])
    };
    let older = pin("0", "이 안으로 결정합니다: 캐시");
    let newer = pin("1", "이 안으로 결정합니다: 인덱스");
    c.inactive(&older);
    assert_eq!(c.cards()[0]["answer"]["delivery_id"], newer);
    let latest = c.answer(&["--text", "새 결정", "--replace", &newer]);
    c.inactive(&newer);
    c.fail(&["deliver", "claim", &newer], "comment already sent:");
    c.run(&["comment", "delete", latest["delivery_id"].as_str().unwrap()]);
    assert_eq!(c.cards()[0]["state"], "open");
}

#[test]
fn removed_option_returning_cannot_revive_a_displaced_answer() {
    let c = Case::new();
    let question = "주문 조회 지연을 어떤 방식으로 줄일까요?";
    let p1 = c.answer(&["--choice", "1"]);
    c.patch(question, "다른 방법");
    assert_eq!(c.cards()[0]["state"], "open");
    let p2 = c.answer(&["--choice", "0"]);
    c.patch(question, "인덱스");
    assert_eq!(c.cards()[0]["answer"], p2["answer"]);
    c.inactive(p1["delivery_id"].as_str().unwrap());
    let id = p2["delivery_id"].as_str().unwrap();
    assert_eq!(c.status(id)["comment"]["resolved"], false);
    c.run(&["comment", "delete", id]);
    assert_eq!(c.cards()[0]["state"], "open");
}

#[test]
fn open_commands_and_show_only_instruct_the_current_answer() {
    let c = Case::new();
    let deliver = ["decision", "deliver-form", &c.id];
    c.run(&["fill", &c.id, "pick=A", "--submit"]);
    let a = c.json(&deliver);
    c.run(&["fill", &c.id, "pick=B", "--submit"]);
    let b = c.json(&deliver);
    c.inactive(a["delivery_id"].as_str().unwrap());
    let open = c.run(&["comments", &c.id, "--open"]);
    assert!(open.contains(b["delivery_id"].as_str().unwrap()));
    assert_eq!(open.matches("작업하세요").count(), 1);
    let answer = c.answer(&["--choice", "0"]);
    let first = answer["delivery_id"].as_str().unwrap();
    let second = c.answer(&["--choice", "1", "--replace", first]);
    c.inactive(first);
    let id = second["delivery_id"].as_str().unwrap();
    c.run(&["comment", "resolve", id]);
    c.inactive(id);
}

#[test]
fn flags_survive_a_crash_before_resolve() {
    for mode in ["dismiss", "via", "replace"] {
        let c = Case::new();
        let (key, rev) = c.key_rev();
        let first = match mode {
            "dismiss" => c.json(&["decision", "dismiss", &key, "--rev", &rev]),
            "via" => c.answer(&["--text", "회의에서 결정", "--via", "agent"]),
            _ => c.answer(&["--choice", "0"]),
        };
        let prior = first["delivery_id"].as_str().unwrap();
        let second = (mode == "replace").then(|| c.answer(&["--choice", "1", "--replace", prior]));
        c.interrupt_before_resolve();
        assert_eq!(c.status(prior)["comment"]["resolved"], true);
        assert!(!c.root.join(".local/claims").join(prior).exists());
        let card = &c.cards()[0];
        assert_eq!(card["answer"], second.as_ref().unwrap_or(&first)["answer"]);
        if let Some(second) = second {
            c.run(&["comment", "delete", second["delivery_id"].as_str().unwrap()]);
            assert_eq!(c.cards()[0]["state"], "open");
        } else {
            if mode == "via" {
                assert_eq!(card["state"], "done");
                assert_eq!(card["answer"]["delivery"]["state"], "delivered");
            } else {
                assert_eq!(card["state"], "dismissed");
                assert!(card["answer"]["delivery"].is_null());
            }
            let next = c.answer(&["--text", "갱신", "--replace", prior]);
            assert_eq!(next["state"], "answered");
            assert_ne!(next["delivery_id"], prior);
        }
    }
}

#[test]
fn notice_recovery_can_only_take_the_expired_claim_it_observed() {
    let c = Case::new();
    let answer = c.answer(&["--choice", "0"]);
    let id = answer["delivery_id"].as_str().unwrap();
    let old = c.run(&["deliver", "claim", id, "--route", "notice-file"]);
    let recover = ["deliver", "claim", id, "--expected-token", &old];
    c.fail(&recover, "comment already claimed:");
    let path = c.root.join(".local/claims").join(id);
    let expire = || {
        fs::File::open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
    };
    expire();
    let next = c.run(&recover);
    assert_ne!(old, next);
    expire();
    c.fail(&recover, "claim token no longer matches");
    assert_eq!(c.status(id)["token"], next);
    c.run(&["deliver", "release", id, "--token", &next]);
    c.fail(&recover, "claim token no longer matches");
    assert_eq!(c.status(id)["state"], "unclaimed");
}

#[test]
fn cards_follow_live_claims_with_or_without_recipient() {
    let c = Case::new();
    let fixture: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/decision-cards.json")).unwrap();
    let examples = &fixture["cards"];
    let open = c.cards();
    check_shape(&open[0], &examples[0]);
    check_shape(&open[0]["options"][0], &examples[0]["options"][0]);
    check_shape(&open[1], &examples[3]);
    let answer = c.answer(&["--choice", "0", "--text", "진행"]);
    let id = answer["delivery_id"].as_str().unwrap();
    let recipient = json!({"address":"t7abc", "created_ms":1797300000000u64, "machine":null});
    let check = |state: &str, expected: &Value| {
        let mut delivery = c.cards()[0]["answer"]["delivery"].take();
        assert_eq!(delivery["state"], state);
        assert_eq!(
            delivery
                .as_object_mut()
                .unwrap()
                .remove("recipient")
                .as_ref(),
            Some(expected)
        );
        let status = c.status(id);
        assert!(delivery["age_ms"].as_u64() <= status["age_ms"].as_u64());
        delivery["age_ms"] = status["age_ms"].clone();
        assert_eq!(delivery, status);
    };
    check("unclaimed", &Value::Null);
    let old = c.run(&["deliver", "claim", id]);
    check("claimed", &Value::Null);
    c.run(&["deliver", "release", id, "--token", &old]);
    let token = c.run(&[
        "deliver",
        "claim",
        id,
        "--route",
        "notice-file",
        "--recipient",
        &recipient.to_string(),
    ]);
    check("claimed", &recipient);
    c.fail(&["deliver", "claim", id], "comment already claimed");
    c.run(&["deliver", "sent", id, "--token", &token]);
    check("sent", &recipient);
    check_shape(&c.cards()[0]["answer"], &examples[1]["answer"]);
    c.run(&["deliver", "delivered", id, "--token", &token]);
    check("delivered", &recipient);
    assert_eq!(c.cards()[0]["state"], "answered");
}

#[test]
fn form_feedback_is_unique_per_current_submission() {
    let c = Case::new();
    let deliver = ["decision", "deliver-form", &c.id];
    c.fail(&deliver, "not been submitted");
    c.run(&["fill", &c.id, "pick=A", "memo=첫 응답", "--submit"]);
    let form = &c.cards()[1];
    assert_eq!(form["state"], "answered");
    assert!(form["answer"]["delivery"].is_null());
    let first = c.json(&deliver);
    let id = first["delivery_id"].as_str().unwrap();
    assert_eq!(first["already"], false);
    assert_eq!(c.json(&deliver), json!({"already":true, "delivery_id":id}));
    let view = c.view();
    assert_eq!(view["feedback"].as_array().unwrap().len(), 1);
    assert!(
        view["feedback"][0]["body"]
            .as_str()
            .unwrap()
            .contains("메모: 첫 응답")
    );
    assert_eq!(view["decisions"], c.cards());
    c.run(&["comment", "resolve", id]);
    assert_eq!(c.cards()[1]["state"], "done");
    c.run(&["fill", &c.id, "pick=B"]);
    assert_eq!(c.cards()[1]["state"], "open");
    c.fail(&deliver, "not been submitted");
    c.run(&["fill", &c.id, "--submit"]);
    assert_eq!(c.cards()[1]["state"], "answered");
    let second = c.json(&deliver);
    assert_ne!(second["delivery_id"], id);
    assert_eq!(c.view()["feedback"].as_array().unwrap().len(), 2);
    c.publish(&REPORT.replace("선택지 |", "바뀐 질문 |"));
    assert_eq!(
        c.status(second["delivery_id"].as_str().unwrap())["comment"]["resolved"],
        true
    );
    assert_eq!(c.cards()[1]["state"], "open");
    c.fail(&deliver, "not been submitted");
}

#[test]
fn active_lists_open_and_answered_without_opening_done_receipts() {
    let c = Case::new();
    let active = || c.json(&["decision", "list", "--state", "active"])["cards"].take();
    assert_eq!(active(), c.cards());
    let first = c.answer(&["--choice", "0"]);
    assert_eq!(active(), c.cards());
    let id = first["delivery_id"].as_str().unwrap();
    c.run(&["comment", "resolve", id]);
    let all = c.cards();
    assert_eq!(all[0]["state"], "done");
    fs::create_dir_all(c.root.join(".local/claims")).unwrap();
    fs::write(c.root.join(".local/claims").join(id), "invalid receipt").unwrap();
    assert_eq!(active(), json!([all[1]]));
    c.run(&["fill", &c.id, "pick=A", "--submit"]);
    assert_eq!(active()[0]["state"], "answered");
    assert_eq!(active().as_array().unwrap().len(), 1);
    let other = Case::new();
    let (key, rev) = other.key_rev();
    other.json(&["decision", "dismiss", &key, "--rev", &rev]);
    assert_eq!(
        other.json(&["decision", "list", "--state", "active"])["cards"],
        json!([other.cards()[1]])
    );
}

#[test]
fn closed_decisions_and_stale_submissions_cannot_acquire_or_renew_claims() {
    let c = Case::new();
    let (key, rev) = c.key_rev();
    let deny = |answer: &Value| {
        let id = answer["delivery_id"].as_str().unwrap();
        c.fail(&["deliver", "claim", id], "comment already sent:");
        assert!(!c.root.join(".local/claims").join(id).exists());
    };
    let dismissed = c.json(&["decision", "dismiss", &key, "--rev", &rev]);
    deny(&dismissed);
    let via = c.answer(&[
        "--choice",
        "0",
        "--via",
        "agent",
        "--replace",
        dismissed["delivery_id"].as_str().unwrap(),
    ]);
    deny(&via);
    let first = c.answer(&[
        "--choice",
        "1",
        "--replace",
        via["delivery_id"].as_str().unwrap(),
    ]);
    let next = c.answer(&[
        "--choice",
        "0",
        "--replace",
        first["delivery_id"].as_str().unwrap(),
    ]);
    c.interrupt_before_resolve();
    deny(&first);
    let id = next["delivery_id"].as_str().unwrap();
    c.run(&["comment", "resolve", id]);
    deny(&next);
    c.run(&["comment", "reopen", id]);
    let token = c.run(&["deliver", "claim", id]);
    c.run(&["comment", "resolve", id]);
    let path = c.root.join(".local/claims").join(id);
    let before = fs::read(&path).unwrap();
    c.fail(
        &["deliver", "refresh", id, "--token", &token],
        "comment already sent:",
    );
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    c.fail(&["deliver", "claim", id], "comment already sent:");
    assert_eq!(fs::read(&path).unwrap(), before);
    c.run(&["deliver", "release", id, "--token", &token]);
    c.run(&["fill", &c.id, "pick=A", "--submit"]);
    let form = c.json(&["decision", "deliver-form", &c.id]);
    c.run(&["fill", &c.id, "pick=B", "--submit"]);
    deny(&form);
}

#[test]
fn legacy_phrase_on_stats_stays_an_ordinary_pin_and_reply() {
    let c = Case::new();
    let source = format!("{REPORT}\n## 측정값\n::stats\n캐시 | 42ms\n::\n");
    assert_eq!(c.publish(&source), c.id);
    let view = c.view();
    let stats = view["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["blocks"].as_array().unwrap())
        .find(|b| b["kind"] == "stats")
        .unwrap();
    let body = "이 안으로 결정합니다: 캐시";
    let id = c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        stats["id"].as_str().unwrap(),
        "--version",
        "2",
        "--row",
        "0",
        "--body",
        body,
    ]);
    let reply = c.run(&["comment", "reply", &id, "--body", "측정 질문입니다."]);
    for version in [2, 3] {
        if version == 3 {
            c.publish(&source.replace("주문 조회 개선안", "다음 리비전"));
        }
        let view = c.view();
        assert_eq!(view["version"], version);
        assert!(view["pins"][0].get("decide").is_none());
        assert_eq!(c.cards()[0]["state"], "open");
        assert!(c.run(&["comments", &c.id, "--open"]).contains(&id));
        for (message, text) in [(&id, body), (&reply, "측정 질문입니다.")] {
            assert_eq!(
                c.status(message)["comment"],
                json!({"exists":true,"resolved":false,"outdated":false})
            );
            let agent = c.run(&["comment", "show", message, "--for-agent"]);
            assert!(
                agent.contains(text)
                    && agent.contains("Change only this block.")
                    && !agent.contains("Decision:"),
                "{agent}"
            );
            let token = c.run(&["deliver", "claim", message]);
            c.run(&["deliver", "refresh", message, "--token", &token]);
            c.run(&["deliver", "release", message, "--token", &token]);
        }
    }
}

#[test]
fn view_marks_decision_pins_without_changing_ordinary_comment_delivery() {
    let c = Case::new();
    let block = &c.cards()[0]["report"]["block"];
    let pin = c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        block.as_str().unwrap(),
        "--body",
        "근거는?",
    ]);
    let token = c.run(&["deliver", "claim", &pin]);
    c.run(&["deliver", "release", &pin, "--token", &token]);
    let reply = c.run(&["comment", "reply", &pin, "--body", "답변", "--resolve"]);
    assert!(!c.run(&["deliver", "claim", &reply]).is_empty());
    let a = c.answer(&["--choice", "1"]);
    c.answer(&[
        "--text",
        "다른 안",
        "--replace",
        a["delivery_id"].as_str().unwrap(),
    ]);
    let pins = &c.view()["pins"];
    assert!(pins[0].get("decide").is_none());
    assert!(pins[1]["decide"].is_object() && pins[2]["decide"].is_object());
}

#[cfg(unix)]
impl Case {
    fn as_agent(&self, args: &[&str], identity: &Value) -> String {
        use std::os::unix::fs::PermissionsExt;
        let hc = self.temp.path().join("hc");
        fs::write(
            &hc,
            r#"#!/bin/sh
[ "$1" = get ] && [ "$2" = --json ] && [ "$3" = "$HC_TERMINAL_ID" ] || exit 1
printf '%s\n' "$S16_AGENT"
"#,
        )
        .unwrap();
        fs::set_permissions(&hc, fs::Permissions::from_mode(0o755)).unwrap();
        ok(self
            .cmd(args)
            .env("PATH", self.temp.path())
            .env("HC_TERMINAL_ID", identity["address"].as_str().unwrap())
            .env("S16_AGENT", identity.to_string())
            .output()
            .unwrap())
    }

    fn publish_as(&self, identity: &Value, title: &str) {
        let draft = self.temp.path().join("report.ade.md");
        fs::write(&draft, REPORT.replace("주문 조회 개선안", title)).unwrap();
        assert_eq!(
            self.as_agent(&["publish", draft.to_str().unwrap()], identity),
            self.id
        );
    }
}

#[cfg(unix)]
#[test]
fn pointer_get_acknowledges_only_the_original_recipient_and_never_finishes_work() {
    let c = Case::new();
    let owner = json!({"address":"t1","machine":"alpha","created_ms":50});
    c.publish_as(&owner, "원래 작성자");
    let key = c.key_rev().0;
    let get = |identity: &Value| {
        serde_json::from_str::<Value>(
            &c.as_agent(&["decision", "get", &key, "--ack", "--json"], identity),
        )
        .unwrap()
    };
    assert_eq!(get(&owner)["state"], "open");
    let answer = c.answer(&["--choice", "1"]);
    let id = answer["delivery_id"].as_str().unwrap();
    let path = c.root.join(".local/claims").join(id);
    let other = json!({"address":"t2", "machine":"alpha","created_ms":50});
    for agent in [
        &other,
        &json!({"address":"t1","machine":"alpha","created_ms":51}),
        &json!({"address":"t1","machine":"beta","created_ms":50}),
    ] {
        assert_eq!(get(agent)["answer"], answer["answer"]);
    }
    assert_eq!(
        c.json(&["decision", "get", &key, "--ack"])["answer"],
        answer["answer"]
    );
    assert!(!path.exists());
    let token = c.run(&["deliver", "claim", id, "--recipient", &other.to_string()]);
    assert_eq!(get(&owner)["answer"]["delivery"]["state"], "claimed");
    c.run(&["deliver", "release", id, "--token", &token]);
    let pulled = get(&owner);
    assert_eq!(pulled["answer"]["delivery"]["state"], "delivered");
    assert_eq!(pulled["state"], "answered");
    assert_eq!(pulled["answer"]["delivery"]["claimed_ms"], Value::Null);
    assert_eq!(c.status(id)["comment"]["resolved"], true);
    assert_eq!(
        c.cards()[0]["answer"]["delivery"]["comment"]["resolved"],
        true
    );
    assert_eq!(c.view()["pins"][0]["resolved"], false);
    assert!(c.run(&["comments", &c.id, "--open"]).contains(id));
    c.fail(&["deliver", "claim", id], "comment already sent:");
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(get(&owner)["state"], "answered");
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
    let next = c.answer(&["--choice", "0", "--replace", id]);
    let next_id = next["delivery_id"].as_str().unwrap();
    c.run(&[
        "deliver",
        "claim",
        next_id,
        "--recipient",
        &owner.to_string(),
    ]);
    assert_eq!(get(&owner)["answer"]["delivery"]["state"], "delivered");
    assert_eq!(c.status(next_id)["comment"]["resolved"], true);
    let last = c.answer(&["--text", "보류", "--replace", next_id]);
    c.publish_as(&other, "다른 작성자");
    assert_eq!(get(&other)["answer"], last["answer"]);
}

#[test]
fn cache_is_disposable_and_skips_unchanged_revisions() {
    let c = Case::new();
    c.answer(&["--text", "보류"]);
    let cards = c.cards();
    let cache = c.root.join(".local/inbox.json");
    fs::remove_file(&cache).unwrap();
    assert_eq!(c.cards(), cards);
    fs::write(&cache, "broken").unwrap();
    assert_eq!(c.cards(), cards);
    let mtime = fs::metadata(&cache).unwrap().modified().unwrap();
    fs::write(c.dir().join("v/1/report.ade.md"), "bad revision").unwrap();
    assert_eq!(c.cards(), cards);
    assert_eq!(fs::metadata(&cache).unwrap().modified().unwrap(), mtime);
}
