use super::{Gate, lines, re};
use std::sync::LazyLock;

const STYLE: [(&str, &str, usize); 10] = [
    ("에 대해", "규제에 대해 논의한다 → 규제를 논의한다", 1),
    ("을 통해", "분석을 통해 → 분석해", 1),
    ("를 통해", "조사를 통해 → 조사해", 1),
    ("에 있어", "에 있어 → 에서", 1),
    ("가지고 있", "경쟁력을 가지고 있다 → 경쟁력이 있다", 1),
    ("되어진", "되어진다 → 된다", 1),
    ("되어지", "되어지다 → 된다", 1),
    ("에 의해", "AI에 의해 생성된 → AI가 만든", 3),
    ("할 수 있", "실행할 수 있다 → 실행한다", 3),
    ("것이다", "늦어진 것이다 → 늦어졌다", 3),
];
const ROUGH: [&str; 4] = ["박아", "박힌", "갈아끼", "때려박"];
static CANDIDATES: LazyLock<regex::Regex> = LazyLock::new(|| {
    let patterns = STYLE
        .iter()
        .map(|(s, _, _)| regex::escape(s).replace(' ', r"\s+"))
        .chain(ROUGH.map(str::to_owned))
        .chain(["[—–·]".into()]);
    regex::Regex::new(&patterns.collect::<Vec<_>>().join("|")).unwrap()
});

#[derive(Default)]
pub(super) struct Lint {
    seen: [usize; STYLE.len()],
}

impl Lint {
    pub(super) fn check(&mut self, s: &str, line: usize, gate: &mut Gate) {
        let mut candidates = CANDIDATES.find_iter(s).peekable();
        if candidates.peek().is_none() {
            return;
        }
        let source = lines(s);
        for m in candidates {
            let line = line + source.partition_point(|l| l.byte <= m.start()) - 1;
            let token = m.as_str();
            let (before, after) = (&s[..m.start()], &s[m.end()..]);
            match token {
                "–" if digit(before.chars().next_back()) && digit(after.chars().next()) => {}
                "—" | "–" | "·" => gate.warn(
                    line,
                    "ko-punct",
                    format!("punctuation {token:?} in report text"),
                    "use a comma, a period or parentheses",
                ),
                _ if ROUGH.contains(&token) => gate.warn(
                    line,
                    "ko-rough",
                    format!("colloquial wording {token:?}"),
                    "저장하다, 교체하다 등 문서체 동사",
                ),
                _ => {
                    let (i, &(phrase, fix, threshold)) = STYLE
                        .iter()
                        .enumerate()
                        .find(|(_, (phrase, _, _))| {
                            token.split_whitespace().eq(phrase.split_whitespace())
                        })
                        .expect("style pattern comes from STYLE");
                    self.seen[i] += 1;
                    if self.seen[i] >= threshold {
                        gate.warn(
                            line,
                            "ko-style",
                            format!("indirect wording {phrase:?}"),
                            fix,
                        );
                    }
                }
            }
        }
    }
}

fn digit(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| {
        ch.is_ascii_digit()
            || (!ch.is_ascii() && re!(r"^\d$").is_match(ch.encode_utf8(&mut [0; 4])))
    })
}
