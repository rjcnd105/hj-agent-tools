// Zero-dependency Bash-oriented shell lexer with quote/escape/substitution/heredoc tracking.

const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone)]
pub(crate) struct Word {
    pub(crate) value: String,
    pub(crate) dynamic: bool,
    pub(crate) quoted_or_escaped: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SimpleCmd {
    pub(crate) words: Vec<Word>,
    pub(crate) sep_kind: Option<SepKind>,
    pub(crate) has_shell_herestring: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SepKind {
    And,
    Or,
    Semi,
    Pipe,
    Newline,
    Amp,
}

#[derive(Debug)]
pub(crate) struct LexOutput {
    pub(crate) commands: Vec<SimpleCmd>,
    pub(crate) nested_scripts: Vec<String>,
}

#[derive(Debug)]
pub(crate) enum LexError {
    UnclosedQuote,
    UnclosedSubst,
    UnclosedHeredoc,
    TooDeep,
}

struct PendingHeredoc {
    delimiter: String,
    strip_tabs: bool,
    quoted: bool,
    target_is_shell: bool,
}

pub(crate) fn is_shell_name(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    matches!(
        base,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "ash" | "eval" | "source" | "."
    )
}

fn has_unquoted_brace_expansion(seg: &str) -> bool {
    // O(n) single-pass stack scan for `{a,b}` or `{1..5}` outside quotes.
    let bytes = seg.as_bytes();
    let mut stack: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                stack.push(false);
                i += 1;
            }
            b'}' => {
                if let Some(has_sep) = stack.pop() {
                    if has_sep {
                        return true;
                    }
                }
                i += 1;
            }
            b',' => {
                if let Some(top) = stack.last_mut() {
                    *top = true;
                }
                i += 1;
            }
            b'.' if i + 1 < bytes.len() && bytes[i + 1] == b'.' => {
                if let Some(top) = stack.last_mut() {
                    *top = true;
                }
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }
    false
}

pub(crate) fn lex_script(src: &str, depth: usize) -> Result<LexOutput, LexError> {
    if depth > MAX_DEPTH {
        return Err(LexError::TooDeep);
    }
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    let mut commands: Vec<SimpleCmd> = Vec::new();
    let mut nested_scripts: Vec<String> = Vec::new();
    let mut cur_words: Vec<Word> = Vec::new();
    let mut cur_has_shell_hs = false;
    let mut pending_heredocs: Vec<PendingHeredoc> = Vec::new();

    let flush_cmd = |commands: &mut Vec<SimpleCmd>,
                     cur_words: &mut Vec<Word>,
                     cur_has_hs: &mut bool,
                     sep: Option<SepKind>| {
        if !cur_words.is_empty() || *cur_has_hs {
            commands.push(SimpleCmd {
                words: std::mem::take(cur_words),
                sep_kind: sep,
                has_shell_herestring: *cur_has_hs,
            });
            *cur_has_hs = false;
        }
    };

    while i < len {
        // Skip horizontal whitespace and line continuations
        while i < len {
            if matches!(bytes[i], b' ' | b'\t' | b'\r') {
                i += 1;
            } else if bytes[i] == b'\\' && i + 1 < len && bytes[i + 1] == b'\n' {
                i += 2;
            } else if bytes[i] == b'\\' && i + 2 < len && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                i += 3;
            } else {
                break;
            }
        }
        if i >= len {
            break;
        }

        let b = bytes[i];

        // Comment at word boundary
        if b == b'#' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Newline: end current command and consume any pending heredocs
        if b == b'\n' {
            flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Newline));
            i += 1;
            if !pending_heredocs.is_empty() {
                for hd in pending_heredocs.drain(..) {
                    let (body, next_i) = consume_heredoc(src, i, &hd.delimiter, hd.strip_tabs)?;
                    i = next_i;
                    if hd.target_is_shell {
                        nested_scripts.push(body);
                    } else if !hd.quoted {
                        // Unquoted heredoc to non-shell command: only command substitutions execute in shell.
                        extract_unquoted_heredoc_substs(&body, &mut nested_scripts)?;
                    }
                }
            }
            continue;
        }

        // Operators and separators
        if b == b';' {
            let step = if i + 1 < len && bytes[i + 1] == b';' { 2 } else { 1 };
            flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Semi));
            i += step;
            continue;
        }
        if b == b'&' {
            if i + 1 < len && bytes[i + 1] == b'&' {
                flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::And));
                i += 2;
            } else if i + 1 < len && bytes[i + 1] == b'>' {
                // &> or &>> redirect: skip target word
                i += if i + 2 < len && bytes[i + 2] == b'>' { 3 } else { 2 };
                let _ = read_word_or_skip_redir_target(src, &mut i, &mut nested_scripts, depth)?;
            } else {
                flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Amp));
                i += 1;
            }
            continue;
        }
        if b == b'|' {
            if i + 1 < len && bytes[i + 1] == b'|' {
                flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Or));
                i += 2;
            } else if i + 1 < len && bytes[i + 1] == b'&' {
                flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Pipe));
                i += 2;
            } else {
                flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Pipe));
                i += 1;
            }
            continue;
        }
        if b == b'(' || b == b')' {
            // Subshell boundary acts as command separator; keep inner commands flowing.
            flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Semi));
            i += 1;
            continue;
        }

        // Process substitution <(...) or >(...)
        if (b == b'<' || b == b'>') && i + 1 < len && bytes[i + 1] == b'(' {
            let (inner, next_i) = scan_paren_subst(src, i + 2, depth + 1)?;
            nested_scripts.push(inner);
            cur_words.push(Word {
                value: "<(...)".into(),
                dynamic: true,
                quoted_or_escaped: false,
            });
            i = next_i;
            continue;
        }

        // Redirections (including optional fd digits like `2>&1`, `1>/dev/null`)
        if let Some(redir_start) = starts_redirection(bytes, i) {
            i = redir_start;
            if bytes[i] == b'<' && i + 1 < len && bytes[i + 1] == b'<' {
                if i + 2 < len && bytes[i + 2] == b'<' {
                    // Here-string <<< word
                    i += 3;
                    let w = read_word_or_skip_redir_target(src, &mut i, &mut nested_scripts, depth)?;
                    if cmd_is_shell_so_far(&cur_words) {
                        if let Some(word) = w {
                            if word.dynamic {
                                cur_has_shell_hs = true;
                            } else {
                                nested_scripts.push(word.value);
                            }
                        } else {
                            cur_has_shell_hs = true;
                        }
                    }
                    continue;
                }
                // Heredoc << or <<-
                i += 2;
                let strip_tabs = if i < len && bytes[i] == b'-' {
                    i += 1;
                    true
                } else {
                    false
                };
                skip_hws(bytes, &mut i);
                let Some(delim_word) = read_word(src, &mut i, &mut nested_scripts, depth)? else {
                    return Err(LexError::UnclosedHeredoc);
                };
                let target_is_shell = cmd_is_shell_so_far(&cur_words);
                pending_heredocs.push(PendingHeredoc {
                    delimiter: delim_word.value,
                    strip_tabs,
                    quoted: delim_word.quoted_or_escaped,
                    target_is_shell,
                });
                continue;
            }
            // Regular redirect: >, >>, >|, >&, <, <>, <&
            if bytes[i] == b'>' {
                i += 1;
                if i < len && matches!(bytes[i], b'>' | b'|' | b'&') {
                    i += 1;
                }
            } else {
                i += 1;
                if i < len && matches!(bytes[i], b'>' | b'&') {
                    i += 1;
                }
            }
            let _ = read_word_or_skip_redir_target(src, &mut i, &mut nested_scripts, depth)?;
            continue;
        }

        // Brace group `{` or `}` as standalone word
        if (b == b'{' || b == b'}')
            && (i + 1 >= len || matches!(bytes[i + 1], b' ' | b'\t' | b'\n' | b'\r' | b';' | b'&' | b'|' | b')'))
        {
            flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, Some(SepKind::Semi));
            i += 1;
            continue;
        }

        // Normal shell word
        if let Some(word) = read_word(src, &mut i, &mut nested_scripts, depth)? {
            cur_words.push(word);
        }
    }

    flush_cmd(&mut commands, &mut cur_words, &mut cur_has_shell_hs, None);
    if !pending_heredocs.is_empty() {
        return Err(LexError::UnclosedHeredoc);
    }

    Ok(LexOutput {
        commands,
        nested_scripts,
    })
}

fn skip_hws(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && matches!(bytes[*i], b' ' | b'\t' | b'\r') {
        *i += 1;
    }
}

fn cmd_is_shell_so_far(words: &[Word]) -> bool {
    for w in words {
        let v = w.value.as_str();
        // Skip env assignments and keyword prefixes
        if is_env_assignment(v)
            || matches!(
                v,
                "if" | "then" | "elif" | "else" | "do" | "while" | "until" | "!" | "time" | "nohup" | "exec" | "builtin" | "command" | "env" | "sudo" | "nice"
            )
        {
            continue;
        }
        return is_shell_name(v) || w.dynamic;
    }
    false
}

pub(crate) fn is_env_assignment(s: &str) -> bool {
    let Some(eq) = s.find('=') else {
        return false;
    };
    if eq == 0 {
        return false;
    }
    let name = &s.as_bytes()[..eq];
    (name[0].is_ascii_alphabetic() || name[0] == b'_')
        && name[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn starts_redirection(bytes: &[u8], i: usize) -> Option<usize> {
    if matches!(bytes[i], b'<' | b'>') {
        return Some(i);
    }
    if bytes[i].is_ascii_digit() {
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j < bytes.len() && matches!(bytes[j], b'<' | b'>') {
            return Some(j);
        }
    }
    None
}

fn read_word_or_skip_redir_target(
    src: &str,
    i: &mut usize,
    nested_scripts: &mut Vec<String>,
    depth: usize,
) -> Result<Option<Word>, LexError> {
    skip_hws(src.as_bytes(), i);
    if *i >= src.len() {
        return Ok(None);
    }
    read_word(src, i, nested_scripts, depth)
}

fn read_word(
    src: &str,
    i: &mut usize,
    nested_scripts: &mut Vec<String>,
    depth: usize,
) -> Result<Option<Word>, LexError> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut val = String::new();
    let mut dynamic = false;
    let mut quoted_or_escaped = false;
    let mut unquoted_chunk = String::new();
    let mut any = false;

    while *i < len {
        let b = bytes[*i];
        // Stop at unquoted word delimiters
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b';' | b'&' | b'|' | b'(' | b')' | b'<' | b'>') {
            break;
        }
        // Check process substitution glued? Handled by '<'/'>' break above.
        any = true;
        match b {
            b'\'' => {
                quoted_or_escaped = true;
                *i += 1;
                let start = *i;
                while *i < len && bytes[*i] != b'\'' {
                    *i += 1;
                }
                if *i >= len {
                    return Err(LexError::UnclosedQuote);
                }
                val.push_str(&src[start..*i]);
                *i += 1;
            }
            b'"' => {
                quoted_or_escaped = true;
                *i += 1;
                while *i < len && bytes[*i] != b'"' {
                    match bytes[*i] {
                        b'\\' => {
                            if *i + 1 >= len {
                                return Err(LexError::UnclosedQuote);
                            }
                            let next = bytes[*i + 1];
                            if next == b'\n' {
                                *i += 2;
                            } else if next == b'\r' && *i + 2 < len && bytes[*i + 2] == b'\n' {
                                *i += 3;
                            } else if matches!(next, b'"' | b'\\' | b'$' | b'`') {
                                val.push(next as char);
                                *i += 2;
                            } else {
                                val.push('\\');
                                let ch = src[*i + 1..].chars().next().unwrap();
                                val.push(ch);
                                *i += 1 + ch.len_utf8();
                            }
                        }
                        b'$' => {
                            dynamic = true;
                            consume_dollar(src, i, &mut val, nested_scripts, depth, true)?;
                        }
                        b'`' => {
                            dynamic = true;
                            let (inner, next_i) = scan_backtick(src, *i + 1)?;
                            nested_scripts.push(inner);
                            val.push_str("`...`");
                            *i = next_i;
                        }
                        _ => {
                            let ch = src[*i..].chars().next().unwrap();
                            val.push(ch);
                            *i += ch.len_utf8();
                        }
                    }
                }
                if *i >= len {
                    return Err(LexError::UnclosedQuote);
                }
                *i += 1;
            }
            b'\\' => {
                if *i + 1 < len && bytes[*i + 1] == b'\n' {
                    // Line continuation inside word
                    *i += 2;
                } else if *i + 2 < len && bytes[*i + 1] == b'\r' && bytes[*i + 2] == b'\n' {
                    *i += 3;
                } else if *i + 1 < len {
                    quoted_or_escaped = true;
                    *i += 1;
                    let ch = src[*i..].chars().next().unwrap();
                    val.push(ch);
                    *i += ch.len_utf8();
                } else {
                    *i += 1;
                }
            }
            b'$' => {
                if *i + 1 < len && bytes[*i + 1] == b'\'' {
                    // ANSI-C quoting $'...' -> mark dynamic to defeat hex/octal obfuscation
                    dynamic = true;
                    quoted_or_escaped = true;
                    *i += 2;
                    while *i < len && bytes[*i] != b'\'' {
                        if bytes[*i] == b'\\' && *i + 1 < len {
                            *i += 2;
                        } else {
                            *i += 1;
                        }
                    }
                    if *i >= len {
                        return Err(LexError::UnclosedQuote);
                    }
                    *i += 1;
                    val.push_str("$'...'");
                } else {
                    dynamic = true;
                    consume_dollar(src, i, &mut val, nested_scripts, depth, false)?;
                }
            }
            b'`' => {
                dynamic = true;
                let (inner, next_i) = scan_backtick(src, *i + 1)?;
                nested_scripts.push(inner);
                val.push_str("`...`");
                *i = next_i;
            }
            _ => {
                let ch = src[*i..].chars().next().unwrap();
                if matches!(ch, '*' | '?') {
                    dynamic = true;
                }
                val.push(ch);
                unquoted_chunk.push(ch);
                *i += ch.len_utf8();
            }
        }
    }

    if !any {
        return Ok(None);
    }
    // Only treat `[` as glob character class when paired with `]` and not standalone `[` / `[[` test builtin.
    if unquoted_chunk != "[" && unquoted_chunk != "[[" {
        if let Some(open) = unquoted_chunk.find('[') {
            if unquoted_chunk[open + 1..].contains(']') {
                dynamic = true;
            }
        }
    }
    if has_unquoted_brace_expansion(&unquoted_chunk) {
        dynamic = true;
    }
    Ok(Some(Word {
        value: val,
        dynamic,
        quoted_or_escaped,
    }))
}

fn consume_dollar(
    src: &str,
    i: &mut usize,
    val: &mut String,
    nested_scripts: &mut Vec<String>,
    depth: usize,
    in_dquote: bool,
) -> Result<(), LexError> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    if *i + 1 >= len {
        val.push('$');
        *i += 1;
        return Ok(());
    }
    match bytes[*i + 1] {
        b'(' => {
            if *i + 2 < len && bytes[*i + 2] == b'(' {
                // Arithmetic $(( ... ))
                let mut j = *i + 3;
                let mut pdepth = 1i32;
                while j + 1 < len && pdepth > 0 {
                    if bytes[j] == b'(' && bytes[j + 1] == b'(' {
                        pdepth += 1;
                        j += 2;
                    } else if bytes[j] == b')' && bytes[j + 1] == b')' {
                        pdepth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                if pdepth != 0 {
                    return Err(LexError::UnclosedSubst);
                }
                val.push_str(&src[*i..j]);
                *i = j;
                Ok(())
            } else {
                let (inner, next_i) = scan_paren_subst(src, *i + 2, depth + 1)?;
                nested_scripts.push(inner);
                val.push_str("$(...)");
                *i = next_i;
                Ok(())
            }
        }
        b'{' => {
            let mut j = *i + 2;
            let mut bdepth = 1usize;
            while j < len && bdepth > 0 {
                match bytes[j] {
                    b'\\' if j + 1 < len => j += 2,
                    b'\'' if !in_dquote => {
                        j += 1;
                        while j < len && bytes[j] != b'\'' {
                            j += 1;
                        }
                        if j >= len {
                            return Err(LexError::UnclosedQuote);
                        }
                        j += 1;
                    }
                    b'"' => {
                        j += 1;
                        while j < len && bytes[j] != b'"' {
                            if bytes[j] == b'\\' && j + 1 < len {
                                j += 2;
                            } else {
                                j += 1;
                            }
                        }
                        if j >= len {
                            return Err(LexError::UnclosedQuote);
                        }
                        j += 1;
                    }
                    b'$' if j + 1 < len && bytes[j + 1] == b'(' => {
                        let (inner, next_j) = scan_paren_subst(src, j + 2, depth + 1)?;
                        nested_scripts.push(inner);
                        j = next_j;
                    }
                    b'{' => {
                        bdepth += 1;
                        j += 1;
                    }
                    b'}' => {
                        bdepth -= 1;
                        j += 1;
                    }
                    _ => j += 1,
                }
            }
            if bdepth != 0 {
                return Err(LexError::UnclosedSubst);
            }
            val.push_str(&src[*i..j]);
            *i = j;
            Ok(())
        }
        b if b.is_ascii_alphabetic() || b == b'_' => {
            let start = *i;
            *i += 2;
            while *i < len && (bytes[*i].is_ascii_alphanumeric() || bytes[*i] == b'_') {
                *i += 1;
            }
            val.push_str(&src[start..*i]);
            Ok(())
        }
        b if matches!(b, b'0'..=b'9' | b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!') => {
            val.push_str(&src[*i..*i + 2]);
            *i += 2;
            Ok(())
        }
        _ => {
            val.push('$');
            *i += 1;
            Ok(())
        }
    }
}

fn scan_paren_subst(src: &str, start: usize, depth: usize) -> Result<(String, usize), LexError> {
    if depth > MAX_DEPTH {
        return Err(LexError::TooDeep);
    }
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut pdepth = 1usize;
    while i < len && pdepth > 0 {
        match bytes[i] {
            b'\\' if i + 1 < len => i += 2,
            b'\'' => {
                i += 1;
                while i < len && bytes[i] != b'\'' {
                    i += 1;
                }
                if i >= len {
                    return Err(LexError::UnclosedQuote);
                }
                i += 1;
            }
            b'"' => {
                i += 1;
                while i < len && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < len {
                        i += 2;
                    } else if bytes[i] == b'$' && i + 1 < len && bytes[i + 1] == b'(' {
                        let (_, next_i) = scan_paren_subst(src, i + 2, depth + 1)?;
                        i = next_i;
                    } else {
                        i += 1;
                    }
                }
                if i >= len {
                    return Err(LexError::UnclosedQuote);
                }
                i += 1;
            }
            b'(' => {
                pdepth += 1;
                i += 1;
            }
            b')' => {
                pdepth -= 1;
                if pdepth == 0 {
                    return Ok((src[start..i].to_string(), i + 1));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    Err(LexError::UnclosedSubst)
}

fn scan_backtick(src: &str, start: usize) -> Result<(String, usize), LexError> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut out = String::new();
    while i < len {
        if bytes[i] == b'\\' && i + 1 < len {
            let nxt = bytes[i + 1];
            if matches!(nxt, b'`' | b'$' | b'\\') {
                out.push(nxt as char);
                i += 2;
            } else {
                out.push('\\');
                let ch = src[i + 1..].chars().next().unwrap();
                out.push(ch);
                i += 1 + ch.len_utf8();
            }
        } else if bytes[i] == b'`' {
            return Ok((out, i + 1));
        } else {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Err(LexError::UnclosedSubst)
}

fn consume_heredoc(
    src: &str,
    start: usize,
    delimiter: &str,
    strip_tabs: bool,
) -> Result<(String, usize), LexError> {
    let mut pos = start;
    let mut body = String::new();
    while pos <= src.len() {
        let rest = &src[pos..];
        let (line, next_pos) = match rest.find('\n') {
            Some(nl) => (&rest[..nl], pos + nl + 1),
            None => (rest, src.len()),
        };
        let line_clean = line.strip_suffix('\r').unwrap_or(line);
        let cmp = if strip_tabs {
            line_clean.trim_start_matches('\t')
        } else {
            line_clean
        };
        if cmp == delimiter {
            return Ok((body, next_pos));
        }
        body.push_str(line_clean);
        body.push('\n');
        if next_pos == src.len() {
            break;
        }
        pos = next_pos;
    }
    Err(LexError::UnclosedHeredoc)
}

fn extract_unquoted_heredoc_substs(body: &str, out: &mut Vec<String>) -> Result<(), LexError> {
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            if i + 2 < bytes.len() && bytes[i + 2] == b'(' {
                i += 3;
            } else {
                let (inner, next_i) = scan_paren_subst(body, i + 2, 1)?;
                out.push(inner);
                i = next_i;
            }
        } else if bytes[i] == b'`' {
            let (inner, next_i) = scan_backtick(body, i + 1)?;
            out.push(inner);
            i = next_i;
        } else {
            i += 1;
        }
    }
    Ok(())
}
