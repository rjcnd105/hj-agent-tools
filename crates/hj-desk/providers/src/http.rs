//! A tiny blocking HTTP client. Providers talk to `dyn Http`, so tests swap the
//! network for canned responses and read back what would have been sent.

use anyhow::{Result, anyhow, ensure};
use serde_json::Value;
use std::{
    hash::{BuildHasher as _, RandomState},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }
}

/// One request. Deliberately not `Debug`: its headers carry credentials.
#[derive(Clone)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Value>,
    multipart: Option<Arc<Vec<u8>>>,
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self { method, url: url.into(), headers: Vec::new(), body: None, multipart: None }
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_owned(), value.into()));
        self
    }

    pub fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    /// A single Jira-style `file` part. `bytes` has already been size-checked by the caller.
    pub fn multipart_file(mut self, filename: &str, mime: &str, bytes: Vec<u8>) -> Result<Self> {
        ensure!(self.method == Method::Post && self.body.is_none(), "Multipart upload needs an empty POST request");
        ensure!(!filename.contains(['\"', '\\']) && !filename.chars().any(char::is_control), "Invalid multipart filename");
        ensure!(!mime.chars().any(char::is_control), "Invalid multipart content type");
        let random = RandomState::new();
        let boundary = (0_u64..)
            .map(|attempt| format!("hjdesk-{:016x}", random.hash_one(attempt)))
            .find(|candidate| !bytes.windows(candidate.len()).any(|window| window == candidate.as_bytes()))
            .expect("a bounded file cannot contain every boundary");
        let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n");
        let tail = format!("\r\n--{boundary}--\r\n");
        let mut payload = Vec::with_capacity(head.len() + bytes.len() + tail.len());
        payload.extend_from_slice(head.as_bytes());
        payload.extend(bytes);
        payload.extend_from_slice(tail.as_bytes());
        self.multipart = Some(Arc::new(payload));
        Ok(self.header("Content-Type", format!("multipart/form-data; boundary={boundary}")))
    }
}

pub trait Http: Send + Sync {
    /// Sends the request and returns the parsed JSON body, `Null` when empty.
    /// A status outside 2xx is an error that names the status and starts the body.
    fn send(&self, request: &Request) -> Result<Value>;
    /// Reads the response without buffering beyond `limit` or exposing the request URL in errors.
    fn get_bytes(&self, _request: &Request, _limit: u64) -> Result<Vec<u8>> {
        Err(anyhow!("Attachment downloads are unavailable"))
    }
}

/// The real network, through `ureq`.
pub struct Ureq {
    agent: ureq::Agent,
}

impl Ureq {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            // Read error bodies ourselves so the message can quote them.
            .http_status_as_error(false)
            .build();
        Self { agent: config.into() }
    }
}

impl Default for Ureq {
    fn default() -> Self {
        Self::new()
    }
}

impl Http for Ureq {
    fn send(&self, request: &Request) -> Result<Value> {
        let what = format!("{} {}", request.method.as_str(), request.url);
        let fail = |err: ureq::Error| anyhow!("{what}: {err}");
        let result = match request.method {
            Method::Get => {
                let mut builder = self.agent.get(&request.url).header("Accept", "application/json");
                for (name, value) in &request.headers {
                    builder = builder.header(name, value);
                }
                builder.call()
            }
            Method::Post | Method::Put => {
                let mut builder = if request.multipart.is_some() {
                    // Never forward a local file to a redirect destination.
                    self.agent.post(&request.url).config().max_redirects(0).build()
                } else if request.method == Method::Post {
                    self.agent.post(&request.url)
                } else {
                    self.agent.put(&request.url)
                };
                builder = builder.header("Accept", "application/json");
                for (name, value) in &request.headers {
                    builder = builder.header(name, value);
                }
                match (&request.multipart, &request.body) {
                    (Some(bytes), _) => builder.send(bytes.as_slice()),
                    (None, Some(body)) => builder.header("Content-Type", "application/json").send(body.to_string()),
                    (None, None) => builder.send_empty(),
                }
            }
        };
        let mut response = result.map_err(fail)?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(fail)?;
        parse_response(&what, status, &text)
    }

    fn get_bytes(&self, request: &Request, limit: u64) -> Result<Vec<u8>> {
        if request.method != Method::Get || request.body.is_some() {
            return Err(anyhow!("An attachment download must be a GET without a body"));
        }
        let mut builder = self
            .agent
            .get(&request.url)
            .config()
            .https_only(true)
            .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
            .build()
            .header("Accept", "*/*");
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        // Do not quote the URL, redirect location, upstream message or response body.
        let mut response = builder.call().map_err(|_| anyhow!("Could not download the attachment"))?;
        if !response.status().is_success() {
            return Err(anyhow!("Attachment download returned {}", response.status().as_u16()));
        }
        if response
            .headers()
            .get("Content-Length")
            .and_then(|length| length.to_str().ok())
            .and_then(|length| length.parse().ok())
            .is_some_and(|size: u64| size > limit)
        {
            return Err(anyhow!("Attachment exceeds the download limit"));
        }
        response.body_mut().with_config().limit(limit).read_to_vec().map_err(|_| anyhow!("Could not read the attachment within the download limit"))
    }
}

/// A response outside 2xx, kept as a type so a provider can word the statuses it understands.
#[derive(Debug)]
pub struct Refused {
    pub status: u16,
    message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

/// The part of a response the providers see, kept apart from transport so it is testable.
pub fn parse_response(what: &str, status: u16, text: &str) -> Result<Value> {
    if !(200..300).contains(&status) {
        let start: String = text.chars().take(300).collect();
        return Err(Refused { status, message: format!("{what} returned {status}: {start}") }.into());
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|err| anyhow!("{what} returned a body that is not JSON: {err}"))
}

/// `Authorization` value for HTTP Basic auth.
pub fn basic_auth(user: &str, password: &str) -> String {
    format!("Basic {}", base64(format!("{user}:{password}").as_bytes()))
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Percent-encodes a query parameter value.
pub fn query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Answers requests with canned bodies in order and keeps what was sent.
    #[derive(Default)]
    pub struct Fake {
        answers: Mutex<VecDeque<Result<Value>>>,
        files: Mutex<VecDeque<Vec<u8>>>,
        pub sent: Mutex<Vec<Request>>,
    }

    impl Fake {
        pub fn new(answers: impl IntoIterator<Item = Value>) -> Self {
            Self { answers: Mutex::new(answers.into_iter().map(Ok).collect()), ..Self::default() }
        }

        /// The same, for answers that include failures.
        pub fn of(answers: impl IntoIterator<Item = Result<Value>>) -> Self {
            Self { answers: Mutex::new(answers.into_iter().collect()), ..Self::default() }
        }

        pub fn with_files(self, files: impl IntoIterator<Item = Vec<u8>>) -> Self {
            *self.files.lock().unwrap() = files.into_iter().collect();
            self
        }

        /// (method, url, body) of every request so far.
        pub fn calls(&self) -> Vec<(Method, String, Option<Value>)> {
            self.sent.lock().unwrap().iter().map(|r| (r.method, r.url.clone(), r.body.clone())).collect()
        }

        pub fn multipart(&self, index: usize) -> Option<Vec<u8>> {
            self.sent.lock().unwrap()[index].multipart.as_ref().map(|bytes| bytes.to_vec())
        }

        pub fn header(&self, index: usize, name: &str) -> Option<String> {
            let sent = self.sent.lock().unwrap();
            sent[index].headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
        }
    }

    impl Http for Fake {
        fn send(&self, request: &Request) -> Result<Value> {
            self.sent.lock().unwrap().push(request.clone());
            self.answers.lock().unwrap().pop_front().unwrap_or(Ok(Value::Null))
        }

        fn get_bytes(&self, request: &Request, limit: u64) -> Result<Vec<u8>> {
            self.sent.lock().unwrap().push(request.clone());
            let bytes = self.files.lock().unwrap().pop_front().ok_or_else(|| anyhow!("No fixture attachment bytes"))?;
            if bytes.len() as u64 > limit {
                return Err(anyhow!("Attachment exceeds the download limit"));
            }
            Ok(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc_4648_vectors() {
        let cases = [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")];
        for (plain, encoded) in cases {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
        assert_eq!(basic_auth("me@x.com", "tok"), "Basic bWVAeC5jb206dG9r");
    }

    #[test]
    fn non_2xx_names_status_and_cuts_the_body() {
        let long = "x".repeat(500);
        let err = parse_response("GET https://h/a", 404, &long).unwrap_err().to_string();
        assert!(err.starts_with("GET https://h/a returned 404: xxx"));
        assert_eq!(err.matches('x').count(), 300);
        assert_eq!(parse_response("POST u", 204, "").unwrap(), Value::Null);
        assert_eq!(parse_response("GET u", 200, r#"{"a":1}"#).unwrap()["a"], 1);
        assert!(parse_response("GET u", 200, "<html>").is_err());
    }

    #[test]
    fn query_encodes_everything_but_unreserved() {
        assert_eq!(
            query(r#"state="OPEN" OR updated_on >= 2026-11-18T00:00:00+00:00"#),
            "state%3D%22OPEN%22%20OR%20updated_on%20%3E%3D%202026-11-18T00%3A00%3A00%2B00%3A00"
        );
    }
}
