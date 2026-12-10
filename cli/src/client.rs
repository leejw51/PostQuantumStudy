//! A small MCP client written against the wire protocol (JSON-RPC 2.0,
//! MCP 2025-11-25), deliberately independent of the SDK the server uses, so
//! that talking to the server is a real test of it.
//!
//! Three transports: a child process on stdio, Streamable HTTP, and the
//! post-quantum channel over TCP.

use std::{path::PathBuf, process::Stdio, time::Duration};

use pq_mcp::channel::{
    self, ChannelConfig, HybridPublicKey, Identity, PqReader, PqWriter, ServerPin,
};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, ChildStdin, ChildStdout},
};

pub const PROTOCOL_VERSION: &str = "2025-11-25";
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub enum ClientError {
    /// The server answered with a JSON-RPC error.
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    /// The connection, the handshake or the framing failed.
    Transport(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Rpc { code, message, .. } => write!(f, "JSON-RPC error {code}: {message}"),
            ClientError::Transport(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl ClientError {
    pub fn code(&self) -> Option<i64> {
        match self {
            ClientError::Rpc { code, .. } => Some(*code),
            ClientError::Transport(_) => None,
        }
    }
}

fn transport(e: impl std::fmt::Display) -> ClientError {
    ClientError::Transport(e.to_string())
}

/// Where the server is.
pub enum Endpoint {
    /// Spawn `program args...` and speak MCP on its stdin/stdout.
    Stdio {
        program: PathBuf,
        args: Vec<String>,
    },
    Http {
        url: String,
        token: Option<String>,
    },
    /// TCP + hybrid post-quantum channel.
    Pq {
        addr: String,
        pin: ServerPin,
        identity: Option<Identity>,
    },
}

enum Transport {
    Stdio {
        child: Child,
        stdin: ChildStdin,
        stdout: tokio::io::Lines<BufReader<ChildStdout>>,
    },
    Http {
        http: reqwest::Client,
        url: String,
        token: Option<String>,
        session: Option<String>,
        initialized: bool,
        /// Messages from the standalone GET event stream.
        events: Option<tokio::sync::mpsc::UnboundedReceiver<Value>>,
        listener: Option<tokio::task::JoinHandle<()>>,
    },
    Pq {
        reader: PqReader<TcpStream>,
        writer: PqWriter<TcpStream>,
    },
}

/// Result of `tools/call`.
#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub is_error: bool,
    /// `structuredContent`, or `null`.
    pub structured: Value,
    /// Concatenated text content.
    pub text: String,
    pub raw: Value,
}

pub struct McpClient {
    transport: Transport,
    next_id: u64,
    /// Notifications received so far (logging, progress, list changes, ...).
    pub notifications: Vec<Value>,
    /// The `initialize` result.
    pub server: Value,
    /// Hybrid key the server proved, on the PQ transport.
    pub server_key: Option<HybridPublicKey>,
    pub transport_name: &'static str,
}

impl McpClient {
    /// Connect and run the `initialize` handshake.
    pub async fn connect(endpoint: Endpoint) -> Result<Self, ClientError> {
        let mut server_key = None;
        let (transport, transport_name) = match endpoint {
            Endpoint::Stdio { program, args } => {
                let mut child = tokio::process::Command::new(&program)
                    .args(&args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::inherit())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| transport(format!("spawn {}: {e}", program.display())))?;
                let stdin = child.stdin.take().ok_or_else(|| transport("no stdin"))?;
                let stdout = child.stdout.take().ok_or_else(|| transport("no stdout"))?;
                (
                    Transport::Stdio {
                        child,
                        stdin,
                        stdout: BufReader::new(stdout).lines(),
                    },
                    "stdio",
                )
            }
            Endpoint::Http { url, token } => (
                Transport::Http {
                    http: reqwest::Client::new(),
                    url,
                    token,
                    session: None,
                    initialized: false,
                    events: None,
                    listener: None,
                },
                "http",
            ),
            Endpoint::Pq {
                addr,
                pin,
                identity,
            } => {
                let stream =
                    tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
                        .await
                        .map_err(|_| transport(format!("connect {addr}: timed out")))?
                        .map_err(|e| transport(format!("connect {addr}: {e}")))?;
                let (reader, writer, key) =
                    channel::connect(stream, &pin, identity.as_ref(), ChannelConfig::default())
                        .await
                        .map_err(|e| transport(format!("post-quantum handshake failed: {e}")))?;
                server_key = Some(key);
                (Transport::Pq { reader, writer }, "pq")
            }
        };
        let mut client = Self {
            transport,
            next_id: 1,
            notifications: Vec::new(),
            server: Value::Null,
            server_key,
            transport_name,
        };
        client.server = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "pq-cli", "version": env!("CARGO_PKG_VERSION") },
                }),
            )
            .await?;
        if let Transport::Http { initialized, .. } = &mut client.transport {
            *initialized = true;
        }
        client
            .notify("notifications/initialized", Value::Null)
            .await?;
        client.open_event_stream().await;
        Ok(client)
    }

    /// HTTP only: open the standalone `GET` event stream. The server sends
    /// notifications that do not belong to a request (logging, resource
    /// updates) there.
    async fn open_event_stream(&mut self) {
        let Transport::Http {
            http,
            url,
            token,
            session: Some(session),
            events,
            listener,
            ..
        } = &mut self.transport
        else {
            return;
        };
        let mut req = http
            .get(url.as_str())
            .header("Accept", "text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .header("Mcp-Session-Id", session.as_str());
        if let Some(t) = token.as_deref() {
            req = req.bearer_auth(t);
        }
        let Ok(mut resp) = req.send().await else {
            return;
        };
        if !resp.status().is_success() {
            return;
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *events = Some(rx);
        *listener = Some(tokio::spawn(async move {
            let mut buffer: Vec<u8> = Vec::new();
            while let Ok(Some(chunk)) = resp.chunk().await {
                buffer.extend_from_slice(&chunk);
                for message in drain_events(&mut buffer) {
                    if tx.send(message).is_err() {
                        return;
                    }
                }
            }
        }));
    }

    /// Move anything waiting on the HTTP event stream into `notifications`.
    fn drain_event_stream(&mut self) {
        if let Transport::Http {
            events: Some(events),
            ..
        } = &mut self.transport
        {
            while let Ok(message) = events.try_recv() {
                self.notifications.push(message);
            }
        }
    }

    /// Send a request and wait for its response. Notifications that arrive
    /// in between are collected in `self.notifications`.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() {
            message["params"] = params;
        }
        tokio::time::timeout(TIMEOUT, self.round_trip(message, Some(id)))
            .await
            .map_err(|_| transport(format!("{method}: no response within {TIMEOUT:?}")))?
    }

    /// `request`, with a progress token attached.
    pub async fn request_with_progress(
        &mut self,
        method: &str,
        mut params: Value,
    ) -> Result<Value, ClientError> {
        params["_meta"] = json!({ "progressToken": format!("p-{}", self.next_id) });
        self.request(method, params).await
    }

    pub async fn notify(&mut self, method: &str, params: Value) -> Result<(), ClientError> {
        let mut message = json!({ "jsonrpc": "2.0", "method": method });
        if !params.is_null() {
            message["params"] = params;
        }
        self.round_trip(message, None).await.map(|_| ())
    }

    /// Send bytes that are not a JSON-RPC message and return the server's
    /// reply, if it sends one within two seconds. For protocol tests.
    pub async fn send_raw_line(&mut self, raw: &str) -> Result<Option<Value>, ClientError> {
        match &mut self.transport {
            Transport::Stdio { stdin, .. } => {
                stdin.write_all(raw.as_bytes()).await.map_err(transport)?;
                stdin.write_all(b"\n").await.map_err(transport)?;
                stdin.flush().await.map_err(transport)?;
            }
            Transport::Pq { writer, .. } => writer.send(raw.as_bytes()).await.map_err(transport)?,
            Transport::Http {
                http,
                url,
                token,
                session,
                ..
            } => {
                let mut req = http
                    .post(url.as_str())
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json, text/event-stream")
                    .header("MCP-Protocol-Version", PROTOCOL_VERSION)
                    .body(raw.to_string());
                if let Some(s) = session {
                    req = req.header("Mcp-Session-Id", s.as_str());
                }
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let resp = req.send().await.map_err(transport)?;
                let text = resp.text().await.map_err(transport)?;
                return Ok(serde_json::from_str(&text).ok());
            }
        }
        match tokio::time::timeout(Duration::from_secs(2), self.read_message()).await {
            Ok(Ok(v)) => Ok(Some(v)),
            Ok(Err(e)) => Err(e),
            Err(_) => Ok(None),
        }
    }

    /// Wait up to `wait` for the next server-initiated notification.
    pub async fn next_notification(&mut self, wait: Duration) -> Option<Value> {
        self.drain_event_stream();
        if !self.notifications.is_empty() {
            return Some(self.notifications.remove(0));
        }
        if let Transport::Http { events, .. } = &mut self.transport {
            let events = events.as_mut()?;
            return tokio::time::timeout(wait, events.recv())
                .await
                .ok()
                .flatten();
        }
        match tokio::time::timeout(wait, self.read_message()).await {
            Ok(Ok(v)) if v.get("id").is_none() => Some(v),
            _ => None,
        }
    }

    async fn read_message(&mut self) -> Result<Value, ClientError> {
        match &mut self.transport {
            Transport::Stdio { stdout, .. } => loop {
                let line = stdout
                    .next_line()
                    .await
                    .map_err(transport)?
                    .ok_or_else(|| transport("server closed stdout"))?;
                if line.trim().is_empty() {
                    continue;
                }
                return serde_json::from_str(&line).map_err(|e| {
                    transport(format!(
                        "server wrote a non-JSON line to stdout: {e}: {line}"
                    ))
                });
            },
            Transport::Pq { reader, .. } => {
                let frame = reader
                    .recv()
                    .await
                    .map_err(transport)?
                    .ok_or_else(|| transport("server closed the channel"))?;
                serde_json::from_slice(&frame).map_err(transport)
            }
            Transport::Http { .. } => Err(transport("http has no standalone read")),
        }
    }

    async fn write_message(&mut self, message: &Value) -> Result<(), ClientError> {
        let text = message.to_string();
        match &mut self.transport {
            Transport::Stdio { stdin, .. } => {
                stdin.write_all(text.as_bytes()).await.map_err(transport)?;
                stdin.write_all(b"\n").await.map_err(transport)?;
                stdin.flush().await.map_err(transport)
            }
            Transport::Pq { writer, .. } => writer.send(text.as_bytes()).await.map_err(transport),
            Transport::Http { .. } => Ok(()),
        }
    }

    /// Classify an incoming message; returns the result if it answers `id`.
    async fn dispatch(
        &mut self,
        message: Value,
        id: Option<u64>,
    ) -> Result<Option<Result<Value, ClientError>>, ClientError> {
        let has_method = message.get("method").is_some();
        match (has_method, message.get("id")) {
            (true, None) => self.notifications.push(message),
            (true, Some(request_id)) => {
                // Server-to-client request. This client offers no capabilities,
                // so only ping can legitimately arrive.
                let reply = if message["method"] == "ping" {
                    json!({ "jsonrpc": "2.0", "id": request_id, "result": {} })
                } else {
                    json!({ "jsonrpc": "2.0", "id": request_id, "error": { "code": -32601, "message": "not supported by pq-cli" } })
                };
                self.write_message(&reply).await?;
            }
            (false, Some(response_id)) if id.is_some() && response_id.as_u64() == id => {
                return Ok(Some(match message.get("error") {
                    Some(e) => Err(ClientError::Rpc {
                        code: e["code"].as_i64().unwrap_or(0),
                        message: e["message"].as_str().unwrap_or_default().to_string(),
                        data: e.get("data").cloned(),
                    }),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                }));
            }
            // An error with a null id (e.g. a parse error) or a stray response.
            _ => self.notifications.push(message),
        }
        Ok(None)
    }

    async fn round_trip(&mut self, message: Value, id: Option<u64>) -> Result<Value, ClientError> {
        if matches!(self.transport, Transport::Http { .. }) {
            return self.http_round_trip(message, id).await;
        }
        self.write_message(&message).await?;
        if id.is_none() {
            return Ok(Value::Null);
        }
        loop {
            let incoming = self.read_message().await?;
            if let Some(result) = self.dispatch(incoming, id).await? {
                return result;
            }
        }
    }

    async fn http_round_trip(
        &mut self,
        message: Value,
        id: Option<u64>,
    ) -> Result<Value, ClientError> {
        let Transport::Http {
            http,
            url,
            token,
            session,
            initialized,
            ..
        } = &mut self.transport
        else {
            return Err(transport("not http"));
        };
        let mut req = http
            .post(url.as_str())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(&message);
        if *initialized {
            req = req.header("MCP-Protocol-Version", PROTOCOL_VERSION);
        }
        if let Some(s) = session.as_deref() {
            req = req.header("Mcp-Session-Id", s);
        }
        if let Some(t) = token.as_deref() {
            req = req.bearer_auth(t);
        }
        let mut resp = req.send().await.map_err(transport)?;
        if let Some(s) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            *session = Some(s.to_string());
        }
        let status = resp.status();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if id.is_none() {
            return if status.is_success() {
                Ok(Value::Null)
            } else {
                Err(transport(format!("HTTP {status}")))
            };
        }
        if !content_type.starts_with("text/event-stream") {
            let text = resp.text().await.map_err(transport)?;
            let Ok(body) = serde_json::from_str::<Value>(&text) else {
                return Err(transport(format!("HTTP {status}: {}", text.trim())));
            };
            return match self.dispatch(body.clone(), id).await? {
                Some(result) => result,
                // An error object without our id (e.g. HTTP 400 parse errors).
                None => match body.get("error") {
                    Some(e) => Err(ClientError::Rpc {
                        code: e["code"].as_i64().unwrap_or(0),
                        message: e["message"].as_str().unwrap_or_default().to_string(),
                        data: e.get("data").cloned(),
                    }),
                    None => Err(transport(format!("HTTP {status}: unexpected body"))),
                },
            };
        }
        // Server-sent events: one JSON-RPC message per event, the response last.
        let mut buffer: Vec<u8> = Vec::new();
        loop {
            let chunk = resp.chunk().await.map_err(transport)?;
            let Some(chunk) = chunk else {
                return Err(transport("event stream ended before the response"));
            };
            buffer.extend_from_slice(&chunk);
            for incoming in drain_events(&mut buffer) {
                if let Some(result) = self.dispatch(incoming, id).await? {
                    self.drain_event_stream();
                    return result;
                }
            }
        }
    }

    // ------------------------------------------------------ MCP helpers --

    /// `tools/list`, following `nextCursor` to the end. Returns the tools
    /// and the number of pages.
    pub async fn list_all(
        &mut self,
        method: &str,
        key: &str,
    ) -> Result<(Vec<Value>, usize), ClientError> {
        let (mut items, mut pages, mut cursor) = (Vec::new(), 0, None::<String>);
        loop {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = self.request(method, params).await?;
            pages += 1;
            items.extend(page[key].as_array().cloned().unwrap_or_default());
            match page["nextCursor"].as_str() {
                Some(next) if pages < 1000 => cursor = Some(next.to_string()),
                _ => return Ok((items, pages)),
            }
        }
    }

    pub async fn call_tool(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> Result<ToolOutcome, ClientError> {
        let raw = self
            .request_with_progress(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await?;
        Ok(tool_outcome(raw))
    }

    /// `call_tool`, turning a tool-level error into `Err`.
    pub async fn tool(&mut self, name: &str, arguments: Value) -> Result<Value, ClientError> {
        let outcome = self.call_tool(name, arguments).await?;
        if outcome.is_error {
            Err(ClientError::Transport(format!(
                "tool {name} failed: {}",
                outcome.text
            )))
        } else {
            Ok(outcome.structured)
        }
    }

    pub async fn read_resource(&mut self, uri: &str) -> Result<String, ClientError> {
        let result = self
            .request("resources/read", json!({ "uri": uri }))
            .await?;
        Ok(result["contents"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    /// Close the session and reap a child process.
    pub async fn close(self) {
        match self.transport {
            Transport::Stdio {
                mut child, stdin, ..
            } => {
                drop(stdin);
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                let _ = child.kill().await;
            }
            Transport::Pq { mut writer, .. } => writer.shutdown().await,
            Transport::Http {
                http,
                url,
                token,
                session: Some(session),
                listener,
                ..
            } => {
                if let Some(listener) = listener {
                    listener.abort();
                }
                let mut req = http.delete(url).header("Mcp-Session-Id", session);
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let _ = req.send().await;
            }
            Transport::Http { .. } => {}
        }
    }
}

/// Take every complete server-sent event out of `buffer` and return the
/// JSON-RPC messages they carry.
/// Take every complete server-sent event out of `buffer` and parse its data.
///
/// The buffer holds raw bytes, and text is decoded one whole event at a
/// time: a network chunk can end in the middle of a multi-byte character (or
/// between `\r` and `\n`), so decoding chunk by chunk corrupts the text.
fn drain_events(buffer: &mut Vec<u8>) -> Vec<Value> {
    let find =
        |haystack: &[u8], needle: &[u8]| haystack.windows(needle.len()).position(|w| w == needle);
    let mut out = Vec::new();
    loop {
        // An event ends at a blank line, written with either line ending.
        let end = match (find(buffer, b"\n\n"), find(buffer, b"\r\n\r\n")) {
            (Some(a), Some(b)) if b < a => b + 4,
            (Some(a), _) => a + 2,
            (None, Some(b)) => b + 4,
            (None, None) => break,
        };
        let bytes: Vec<u8> = buffer.drain(..end).collect();
        let event = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        let data: Vec<&str> = event
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|d| d.strip_prefix(' ').unwrap_or(d))
            .collect();
        if let Ok(message) = serde_json::from_str::<Value>(&data.join("\n")) {
            out.push(message);
        }
    }
    out
}

pub fn tool_outcome(raw: Value) -> ToolOutcome {
    let text = raw["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    ToolOutcome {
        is_error: raw["isError"].as_bool().unwrap_or(false),
        structured: raw.get("structuredContent").cloned().unwrap_or(Value::Null),
        text,
        raw,
    }
}

#[cfg(test)]
mod sse_tests {
    use super::drain_events;

    /// Whatever the chunk boundaries, the text arrives intact.
    #[test]
    fn events_survive_any_chunking() {
        let text = "한국어 양자내성 廣東話 ✓ ".repeat(40);
        let message = serde_json::json!({ "jsonrpc": "2.0", "id": 7, "result": { "text": text } });
        for ending in ["\n", "\r\n"] {
            let wire = format!(
                "event: message{ending}data: {message}{ending}{ending}: keep-alive{ending}{ending}"
            );
            let bytes = wire.as_bytes();
            for size in [1, 2, 3, 5, 7, 64, bytes.len()] {
                let mut buffer = Vec::new();
                let mut got = Vec::new();
                for chunk in bytes.chunks(size) {
                    buffer.extend_from_slice(chunk);
                    got.extend(drain_events(&mut buffer));
                }
                assert_eq!(got.len(), 1, "chunk size {size}, ending {ending:?}");
                assert_eq!(got[0]["result"]["text"], text.as_str(), "chunk size {size}");
                assert!(buffer.is_empty());
            }
        }
    }
}
