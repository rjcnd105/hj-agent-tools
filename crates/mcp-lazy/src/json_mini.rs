// Minimal zero-dependency JSON object extractor preserving exact raw JSON slices.

use std::collections::HashMap;

pub struct JsonObject<'a> {
    fields: HashMap<String, (Option<String>, &'a str)>,
}

impl<'a> JsonObject<'a> {
    pub fn get_raw(&self, key: &str) -> Option<&'a str> {
        self.fields.get(key).map(|(_, raw)| *raw)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(|(s, _)| s.as_deref())
    }
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn parse_top_array(src: &str) -> Option<Vec<&str>> {
    let mut p = Parser::new(src);
    p.skip_ws();
    if p.peek() != Some(b'[') {
        return None;
    }
    p.pos += 1;
    let mut items = Vec::new();
    p.skip_ws();
    if p.peek() == Some(b']') {
        p.pos += 1;
        p.skip_ws();
        return if p.pos == p.bytes.len() {
            Some(items)
        } else {
            None
        };
    }
    loop {
        p.skip_ws();
        let start = p.pos;
        p.skip_value()?;
        items.push(&src[start..p.pos]);
        p.skip_ws();
        match p.peek()? {
            b',' => p.pos += 1,
            b']' => {
                p.pos += 1;
                p.skip_ws();
                return if p.pos == p.bytes.len() {
                    Some(items)
                } else {
                    None
                };
            }
            _ => return None,
        }
    }
}

pub fn parse_top_object(src: &str) -> Option<JsonObject<'_>> {
    let mut p = Parser::new(src);
    p.skip_ws();
    if p.peek() != Some(b'{') {
        return None;
    }
    p.pos += 1;
    let mut fields = HashMap::new();
    p.skip_ws();
    if p.peek() == Some(b'}') {
        p.pos += 1;
        p.skip_ws();
        return if p.pos == p.bytes.len() {
            Some(JsonObject { fields })
        } else {
            None
        };
    }
    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        if p.peek() != Some(b':') {
            return None;
        }
        p.pos += 1;
        p.skip_ws();
        let vstart = p.pos;
        let maybe_str = if p.peek() == Some(b'"') {
            Some(p.parse_string()?)
        } else {
            p.skip_value()?;
            None
        };
        let vraw = &src[vstart..p.pos];
        fields.insert(key, (maybe_str, vraw));
        p.skip_ws();
        match p.peek()? {
            b',' => p.pos += 1,
            b'}' => {
                p.pos += 1;
                p.skip_ws();
                return if p.pos == p.bytes.len() {
                    Some(JsonObject { fields })
                } else {
                    None
                };
            }
            _ => return None,
        }
    }
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_value(&mut self) -> Option<()> {
        self.skip_ws();
        if self.depth > 64 {
            return None;
        }
        match self.peek()? {
            b'"' => {
                self.parse_string()?;
                Some(())
            }
            b'{' => {
                self.depth += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(());
                }
                loop {
                    self.skip_ws();
                    self.parse_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return None;
                    }
                    self.pos += 1;
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            self.depth -= 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.depth += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(());
                }
                loop {
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            self.depth -= 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b't' => {
                if self.src[self.pos..].starts_with("true") {
                    self.pos += 4;
                    Some(())
                } else {
                    None
                }
            }
            b'f' => {
                if self.src[self.pos..].starts_with("false") {
                    self.pos += 5;
                    Some(())
                } else {
                    None
                }
            }
            b'n' => {
                if self.src[self.pos..].starts_with("null") {
                    self.pos += 4;
                    Some(())
                } else {
                    None
                }
            }
            b'-' | b'0'..=b'9' => {
                if self.peek() == Some(b'-') {
                    self.pos += 1;
                }
                let s = self.pos;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
                if self.pos == s {
                    return None;
                }
                if self.peek() == Some(b'.') {
                    self.pos += 1;
                    let f = self.pos;
                    while matches!(self.peek(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                    if self.pos == f {
                        return None;
                    }
                }
                if matches!(self.peek(), Some(b'e' | b'E')) {
                    self.pos += 1;
                    if matches!(self.peek(), Some(b'+' | b'-')) {
                        self.pos += 1;
                    }
                    let e = self.pos;
                    while matches!(self.peek(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                    if self.pos == e {
                        return None;
                    }
                }
                Some(())
            }
            _ => None,
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                match self.peek()? {
                    b'"' => { out.push('"'); self.pos += 1; }
                    b'\\' => { out.push('\\'); self.pos += 1; }
                    b'/' => { out.push('/'); self.pos += 1; }
                    b'b' => { out.push('\u{0008}'); self.pos += 1; }
                    b'f' => { out.push('\u{000c}'); self.pos += 1; }
                    b'n' => { out.push('\n'); self.pos += 1; }
                    b'r' => { out.push('\r'); self.pos += 1; }
                    b't' => { out.push('\t'); self.pos += 1; }
                    b'u' => {
                        self.pos += 1;
                        if self.pos + 4 > self.bytes.len() {
                            return None;
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).ok()?;
                        let code = u16::from_str_radix(hex, 16).ok()?;
                        self.pos += 4;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.pos + 6 <= self.bytes.len()
                                && self.bytes[self.pos] == b'\\'
                                && self.bytes[self.pos + 1] == b'u'
                            {
                                let hex2 = std::str::from_utf8(&self.bytes[self.pos + 2..self.pos + 6]).ok()?;
                                let low = u16::from_str_radix(hex2, 16).ok()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    self.pos += 6;
                                    let cp = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    out.push(char::from_u32(cp)?);
                                    continue;
                                }
                            }
                            return None;
                        }
                        out.push(char::from_u32(code as u32)?);
                    }
                    _ => return None,
                }
            } else {
                let ch = self.src[self.pos..].chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        None
    }
}
