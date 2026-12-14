use super::*;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
/// No Serialize/Display/Clone. Only the explicit execution path reads environment.
pub struct Credential(String);
impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential([REDACTED])")
    }
}
impl Credential {
    pub fn from_environment() -> Result<Self> {
        match std::env::var("DEEPSEEK_API_KEY") {
            Ok(key) => Self::from_optional(Some(key)),
            Err(std::env::VarError::NotPresent) => Err(Error("CREDENTIAL_NOT_CONFIGURED")),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err(Error("INVALID_CREDENTIAL_CONFIGURATION"))
            }
        }
    }
    pub fn from_optional(value: Option<String>) -> Result<Self> {
        let s = value.ok_or(Error("CREDENTIAL_NOT_CONFIGURED"))?;
        if s.trim().is_empty() {
            return Err(Error("CREDENTIAL_NOT_CONFIGURED"));
        }
        if s.len() > 512
            || s.len() < 8
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(Error("INVALID_CREDENTIAL_CONFIGURATION"));
        }
        Ok(Self(s))
    }
    pub(super) fn synthetic() -> Self {
        Self("SYNTHETIC_ONLY_NOT_A_REAL_API_KEY".into())
    }
    pub(super) fn appears_in(&self, text: &str) -> bool {
        text.contains(&self.0)
    }
    fn header(&self) -> String {
        format!("Authorization: Bearer {}", self.0)
    }
}
pub struct HttpReply {
    pub status: u16,
    pub body: Vec<u8>,
}
impl fmt::Debug for HttpReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpReply")
            .field("status", &self.status)
            .field("body", &"[REDACTED]")
            .finish()
    }
}
// Sealed: callers cannot replace the transport with an unchecked implementation.
mod sealed {
    pub trait Sealed {}
}
pub trait SinglePostTransport: sealed::Sealed {
    fn post(&mut self, payload: &[u8], key: &Credential, timeout: u64) -> Result<HttpReply>;
}
pub(super) struct CurlTransport;
impl sealed::Sealed for CurlTransport {}
impl SinglePostTransport for CurlTransport {
    fn post(&mut self, payload: &[u8], key: &Credential, timeout: u64) -> Result<HttpReply> {
        let mut command = Command::new("/usr/bin/curl");
        command.args(["--disable", "--proto", "=https", "--url", ENDPOINT]);
        post_with_command(command, payload, key, timeout)
    }
}

// Production supplies only the fixed HTTPS destination above. The test-only
// receiver supplies a private Unix socket. All body, method and I/O code is shared.
fn post_with_command(
    mut command: Command,
    payload: &[u8],
    key: &Credential,
    timeout: u64,
) -> Result<HttpReply> {
    if timeout == 0 || timeout > 120 {
        return Err(Error("INVALID_CONFIGURATION"));
    }
    let body = std::str::from_utf8(payload).map_err(|_| Error("INVALID_SCHEMA"))?;
    // Fixed executable and destination. No shell, .curlrc, redirects, proxy,
    // retries, environment credentials, files, verbose/trace or URL from history.
    let mut child = command
        .env_clear()
        .args([
            "--silent",
            "--http1.1",
            "--proxy",
            "",
            "--retry",
            "0",
            "--max-redirs",
            "0",
            "--connect-timeout",
            "10",
            "--max-time",
            &timeout.to_string(),
            "--max-filesize",
            "2000000",
            "--request",
            HTTP_METHOD,
            "--write-out",
            "\n%{http_code}",
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error("TRANSPORT_UNAVAILABLE"))?;
    let config = curl_config(body, key);
    let write = child
        .stdin
        .take()
        .ok_or(Error("TRANSPORT_FAILED"))
        .and_then(|mut s| {
            s.write_all(config.as_bytes())
                .map_err(|_| Error("TRANSPORT_FAILED"))
        });
    if write.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error("TRANSPORT_FAILED"));
    }
    let mut bytes = vec![];
    let read = child
        .stdout
        .take()
        .ok_or(Error("TRANSPORT_FAILED"))
        .and_then(|s| {
            s.take(2_000_101)
                .read_to_end(&mut bytes)
                .map_err(|_| Error("TRANSPORT_FAILED"))
        });
    if read.is_err() || bytes.len() > 2_000_100 {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error("UNEXPECTED_RESPONSE"));
    }
    let status = child.wait().map_err(|_| Error("TRANSPORT_FAILED"))?;
    if !status.success() {
        return Err(Error(if status.code() == Some(28) {
            "REQUEST_TIMEOUT"
        } else {
            "TRANSPORT_FAILED"
        }));
    }
    let pos = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .ok_or(Error("UNEXPECTED_RESPONSE"))?;
    let code = std::str::from_utf8(&bytes[pos + 1..])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or(Error("UNEXPECTED_RESPONSE"))?;
    bytes.truncate(pos);
    Ok(HttpReply {
        status: code,
        body: bytes,
    })
}
fn curl_config(body: &str, key: &Credential) -> String {
    // curl config quoting, NOT shell quoting. Both key and body travel on stdin only.
    fn quote(s: &str) -> String {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t")
    }
    format!(
        "header = \"Content-Type: application/json\"\nheader = \"{}\"\ndata-binary = \"{}\"\n",
        quote(&key.header()),
        quote(body)
    )
}

pub struct MockTransport {
    pub calls: u8,
    reply: Option<Result<HttpReply>>,
}
impl MockTransport {
    pub fn with_reply(reply: Result<HttpReply>) -> Self {
        Self {
            calls: 0,
            reply: Some(reply),
        }
    }
    pub fn success() -> Self {
        Self::with_reply(Ok(HttpReply {status:200,body:serde_json::to_vec(&json!({"object":"chat.completion","model":MODEL,
        "choices":[{"index":0,"message":{"role":"assistant","content":"MOCK ONLY: no historical answer generated."},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20,"prompt_cache_hit_tokens":0,"prompt_cache_miss_tokens":10}})).unwrap()}))
    }
}
impl sealed::Sealed for MockTransport {}
impl SinglePostTransport for MockTransport {
    fn post(&mut self, _payload: &[u8], key: &Credential, _timeout: u64) -> Result<HttpReply> {
        if self.calls != 0 {
            return Err(Error("SINGLE_REQUEST_LIMIT"));
        }
        // Header constructed but never returned or logged.
        if !key.header().starts_with("Authorization: Bearer ") {
            return Err(Error("INVALID_CREDENTIAL_CONFIGURATION"));
        }
        self.calls += 1;
        self.reply.take().ok_or(Error("SINGLE_REQUEST_LIMIT"))?
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_and_errors_are_redacted() {
        for v in [None, Some("".into()), Some("  ".into())] {
            assert_eq!(
                Credential::from_optional(v).unwrap_err().0,
                "CREDENTIAL_NOT_CONFIGURED"
            );
        }
        for v in [
            "short",
            "abcdefgh\nAuthorization: attack",
            "abcdefgh\"",
            "密钥密钥密钥",
        ] {
            assert_eq!(
                Credential::from_optional(Some(v.into())).unwrap_err().0,
                "INVALID_CREDENTIAL_CONFIGURATION"
            );
        }
        let key = Credential::synthetic();
        assert_eq!(
            key.header(),
            "Authorization: Bearer SYNTHETIC_ONLY_NOT_A_REAL_API_KEY"
        );
        assert!(!format!("{key:?}").contains("SYNTHETIC_ONLY"));
        assert!(!format!(
            "{:?}",
            HttpReply {
                status: 401,
                body: key.header().into_bytes()
            }
        )
        .contains("SYNTHETIC_ONLY"));
    }
    #[test]
    fn no_retry_after_timeout_or_rate_limit() {
        for response in [
            Err(Error("REQUEST_TIMEOUT")),
            Ok(HttpReply {
                status: 429,
                body: b"untrusted diagnostic".to_vec(),
            }),
        ] {
            let mut t = MockTransport::with_reply(response);
            let k = Credential::synthetic();
            let _ = t.post(b"{}", &k, 1);
            assert_eq!(t.calls, 1);
            assert_eq!(t.post(b"{}", &k, 1).unwrap_err().0, "SINGLE_REQUEST_LIMIT");
        }
    }
}

#[cfg(test)]
mod local_wire {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    use std::time::{Duration, Instant};

    // Separate from portable Cargo tests because it needs permission for AF_UNIX bind.
    #[test]
    #[ignore = "requires the reviewed private fixture and a local Unix socket"]
    fn compact_exact_http_body() {
        let raw = std::fs::read(std::env::var_os("KOUHAI_LIVE_WIRE_FILE").unwrap()).unwrap();
        assert_eq!(
            sha256(&raw),
            "76ee64d0dbcc33de381ee83b1d365f006e138f6f29e4c47c16c6bd3b5a3f6c10"
        );
        let dir = std::path::PathBuf::from(format!(
            "/private/tmp/kouhai-smoke-wire-{}",
            uuid::Uuid::new_v4()
        ));
        storage::create(&dir).unwrap();
        let socket = dir.join("peer");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let expected = sha256(&raw);
        let sender = std::thread::spawn(move || {
            let mut cmd = Command::new("/usr/bin/curl");
            cmd.args(["--disable", "--proto", "=http", "--unix-socket"])
                .arg(socket)
                .args(["--url", "http://localhost/chat/completions"]);
            post_with_command(cmd, &raw, &Credential::synthetic(), 5)
                .unwrap()
                .status
        });
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(_) => panic!("local mock connection unavailable"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut lines = (&mut reader).lines();
        assert_eq!(
            lines.next().unwrap().unwrap(),
            "POST /chat/completions HTTP/1.1"
        );
        let mut length = None;
        for line in lines {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                length = Some(n.parse::<usize>().unwrap());
            }
        }
        assert_eq!(length, Some(6511));
        let mut body = vec![0; 6511];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(sha256(&body), expected);
        // A redirect response cannot trigger a second local request.
        stream.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /again\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        drop(stream);
        assert_eq!(sender.join().unwrap(), 307);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
