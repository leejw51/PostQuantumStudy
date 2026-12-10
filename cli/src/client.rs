//! A small MCP client written against the wire protocol (JSON-RPC 2.0,
//! MCP 2025-11-25), deliberately independent of the SDK the server uses, so
//! that talking to the server is a real test of it.
//!
//! Three transports: a child process on stdio, Streamable HTTP, and the
//! post-quantum channel over TCP.

use std::{path::PathBuf, process::Stdio, time::Duration};

use tokio::{sync::mpsc, time::Instant};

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
/// Longest a post-quantum handshake may take once TCP is connected.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Responses nobody is waiting for that are kept (see `McpClient::unclaimed`).
const MAX_UNCLAIMED: usize = 64;
/// Complete messages the reader task may hold before the server has to wait.
const INCOMING_QUEUE: usize = 256;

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

/// A background task that stops when its owner goes away. Without this a
/// client dropped without `close()` (a cancelled request, an early return)
/// leaves the task, and the connection it reads, running.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What the reader task of a stream transport hands over.
enum Read {
    Message(Value),
    /// One unusable message; the stream itself is still in step.
    Garbage(ClientError),
    /// The stream ended or broke. Nothing follows.
    Closed(ClientError),
}

/// Complete messages from a stream transport (stdio, PQ channel).
///
/// One task owns the read half and reads whole messages; callers wait on the
/// queue. Waiting on a queue can be given up at any time (a timeout, a
/// dropped future) without losing bytes, which reading a frame cannot: a
/// read abandoned in the middle of a PQ frame leaves the rest of that frame
/// to be taken for the next length prefix.
struct Incoming {
    queue: mpsc::Receiver<Read>,
    _reader: AbortOnDrop,
}

impl Incoming {
    /// Start the reader task. `reader` puts one item per message on the
    /// queue and returns after `Closed`, or when the queue is gone.
    fn spawn<F>(reader: impl FnOnce(mpsc::Sender<Read>) -> F) -> Self
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let (tx, queue) = mpsc::channel(INCOMING_QUEUE);
        Self {
            queue,
            _reader: AbortOnDrop(tokio::spawn(reader(tx))),
        }
    }
}

/// Reader of a child's stdout: one JSON-RPC message per line.
async fn read_stdio(stdout: ChildStdout, queue: mpsc::Sender<Read>) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        let item = match lines.next_line().await {
            Ok(Some(line)) if line.trim().is_empty() => continue,
            Ok(Some(line)) => match serde_json::from_str(&line) {
                Ok(message) => Read::Message(message),
                Err(e) => Read::Garbage(transport(format!(
                    "server wrote a non-JSON line to stdout: {e}: {line}"
                ))),
            },
            Ok(None) => Read::Closed(transport("server closed stdout")),
            Err(e) => Read::Closed(transport(e)),
        };
        let last = matches!(item, Read::Closed(_));
        if queue.send(item).await.is_err() || last {
            return;
        }
    }
}

/// Reader of the PQ channel: one JSON-RPC message per frame. Any channel
/// error is fatal (the record layer cannot resynchronize); a frame that
/// decrypts but is not JSON is not.
async fn read_pq(mut reader: PqReader<TcpStream>, queue: mpsc::Sender<Read>) {
    loop {
        let item = match reader.recv().await {
            Ok(Some(frame)) => match serde_json::from_slice(&frame) {
                Ok(message) => Read::Message(message),
                Err(e) => Read::Garbage(transport(e)),
            },
            Ok(None) => Read::Closed(transport("server closed the channel")),
            Err(e) => Read::Closed(transport(e)),
        };
        let last = matches!(item, Read::Closed(_));
        if queue.send(item).await.is_err() || last {
            return;
        }
    }
}

/// An HTTP session id. If the client is dropped without `close()`, the
/// session is still ended (best effort), so the server does not keep it.
struct HttpSession {
    http: reqwest::Client,
    url: String,
    token: Option<String>,
    id: Option<String>,
}

impl HttpSession {
    fn delete(&mut self) -> Option<reqwest::RequestBuilder> {
        let id = self.id.take()?;
        let mut req = self
            .http
            .delete(self.url.as_str())
            .header("Mcp-Session-Id", id);
        if let Some(t) = self.token.as_deref() {
            req = req.bearer_auth(t);
        }
        Some(req)
    }
}

impl Drop for HttpSession {
    fn drop(&mut self) {
        // Drop cannot wait, so the DELETE runs as its own short task. Outside
        // a runtime (or while it shuts down) there is nothing to run it on.
        if let (Some(req), Ok(runtime)) = (self.delete(), tokio::runtime::Handle::try_current()) {
            runtime.spawn(async move {
                let _ = req.timeout(Duration::from_secs(5)).send().await;
            });
        }
    }
}

enum Transport {
    Stdio {
        child: Child,
        stdin: ChildStdin,
        incoming: Incoming,
    },
    Http {
        session: HttpSession,
        initialized: bool,
        /// Messages from the standalone GET event stream.
        events: Option<mpsc::UnboundedReceiver<Value>>,
        /// Reads that stream; aborted when the client goes away.
        listener: Option<AbortOnDrop>,
    },
    Pq {
        writer: PqWriter<TcpStream>,
        incoming: Incoming,
    },
}

/// What kind of JSON-RPC message this is, from the client's side.
enum Kind {
    Notification,
    /// The server asks the client something (only `ping` is supported).
    ServerRequest,
    /// A result or an error, answering some request (or none: id `null`).
    Response,
}

fn kind(message: &Value) -> Kind {
    match (message.get("method").is_some(), message.get("id")) {
        (true, None) => Kind::Notification,
        (true, Some(_)) => Kind::ServerRequest,
        (false, _) => Kind::Response,
    }
}

fn response_result(message: &Value) -> Result<Value, ClientError> {
    match message.get("error") {
        Some(e) => Err(ClientError::Rpc {
            code: e["code"].as_i64().unwrap_or(0),
            message: e["message"].as_str().unwrap_or_default().to_string(),
            data: e.get("data").cloned(),
        }),
        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
    }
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
    /// Responses that arrived while no request was waiting for them: an
    /// error with a `null` id (the reply to input the server could not
    /// parse), or the late answer to a request that had timed out. A request
    /// looks here first. Only the newest few are kept.
    pub unclaimed: Vec<Value>,
    /// Set once the connection is unusable; every later call returns it.
    dead: Option<ClientError>,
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
                let incoming = Incoming::spawn(|queue| read_stdio(stdout, queue));
                (
                    Transport::Stdio {
                        child,
                        stdin,
                        incoming,
                    },
                    "stdio",
                )
            }
            Endpoint::Http { url, token } => (
                Transport::Http {
                    session: HttpSession {
                        http: http_client_for(&url),
                        url,
                        token,
                        id: None,
                    },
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
                // A listener that accepts and then says nothing (a wrong
                // port, a stuck server) must not hang the client for ever.
                let (reader, writer, key) = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    channel::connect(stream, &pin, identity.as_ref(), ChannelConfig::default()),
                )
                .await
                .map_err(|_| {
                    transport(format!(
                        "post-quantum handshake with {addr} timed out after {} s",
                        HANDSHAKE_TIMEOUT.as_secs()
                    ))
                })?
                .map_err(|e| transport(format!("post-quantum handshake failed: {e}")))?;
                server_key = Some(key);
                (
                    Transport::Pq {
                        writer,
                        incoming: Incoming::spawn(|queue| read_pq(reader, queue)),
                    },
                    "pq",
                )
            }
        };
        let mut client = Self {
            transport,
            next_id: 1,
            notifications: Vec::new(),
            unclaimed: Vec::new(),
            dead: None,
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
            session,
            events,
            listener,
            ..
        } = &mut self.transport
        else {
            return;
        };
        let Some(id) = session.id.as_deref() else {
            return;
        };
        let mut req = session
            .http
            .get(session.url.as_str())
            .header("Accept", "text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .header("Mcp-Session-Id", id);
        if let Some(t) = session.token.as_deref() {
            req = req.bearer_auth(t);
        }
        let Ok(mut resp) = req.send().await else {
            return;
        };
        if !resp.status().is_success() {
            return;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        *events = Some(rx);
        *listener = Some(AbortOnDrop(tokio::spawn(async move {
            let mut buffer: Vec<u8> = Vec::new();
            while let Ok(Some(chunk)) = resp.chunk().await {
                buffer.extend_from_slice(&chunk);
                for message in drain_events(&mut buffer) {
                    if tx.send(message).is_err() {
                        return;
                    }
                }
            }
        })));
    }

    /// HTTP only: the `Mcp-Session-Id` the server gave this client.
    pub fn session_id(&self) -> Option<&str> {
        match &self.transport {
            Transport::Http { session, .. } => session.id.as_deref(),
            _ => None,
        }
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
        self.round_trip(message, Some(id)).await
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
        if let Transport::Http { session, .. } = &mut self.transport {
            let mut req = session
                .http
                .post(session.url.as_str())
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .header("MCP-Protocol-Version", PROTOCOL_VERSION)
                .body(raw.to_string());
            if let Some(id) = session.id.as_deref() {
                req = req.header("Mcp-Session-Id", id);
            }
            if let Some(t) = session.token.as_deref() {
                req = req.bearer_auth(t);
            }
            let resp = req.send().await.map_err(transport)?;
            let text = resp.text().await.map_err(transport)?;
            return Ok(serde_json::from_str(&text).ok());
        }
        self.write_text(raw).await?;
        // The reply, if any, is a response. Notifications that arrive first
        // are kept as usual.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let message = match tokio::time::timeout_at(deadline, self.read_message()).await {
                Ok(message) => message?,
                Err(_) => return Ok(None),
            };
            match kind(&message) {
                Kind::Response => return Ok(Some(message)),
                Kind::Notification => self.notifications.push(message),
                Kind::ServerRequest => self.answer_server_request(&message).await?,
            }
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
        // One deadline for the whole wait: messages that are not
        // notifications do not extend it.
        let deadline = Instant::now() + wait;
        loop {
            let message = tokio::time::timeout_at(deadline, self.read_message())
                .await
                .ok()?
                .ok()?;
            match kind(&message) {
                Kind::Notification => return Some(message),
                // Not what the caller is waiting for, but not to be lost.
                Kind::Response => self.keep_unclaimed(message),
                Kind::ServerRequest => self.answer_server_request(&message).await.ok()?,
            }
        }
    }

    /// Next complete message of a stream transport.
    ///
    /// Safe to abandon (timeout, dropped future): it waits on the reader
    /// task's queue and takes a message only when a whole one is there.
    async fn read_message(&mut self) -> Result<Value, ClientError> {
        if let Some(e) = &self.dead {
            return Err(e.clone());
        }
        let incoming = match &mut self.transport {
            Transport::Stdio { incoming, .. } | Transport::Pq { incoming, .. } => incoming,
            Transport::Http { .. } => return Err(transport("http has no standalone read")),
        };
        let closed = match incoming.queue.recv().await {
            Some(Read::Message(message)) => return Ok(message),
            Some(Read::Garbage(e)) => return Err(e),
            Some(Read::Closed(e)) => e,
            None => transport("the connection's reader stopped"),
        };
        self.dead = Some(closed.clone());
        Err(closed)
    }

    async fn write_message(&mut self, message: &Value) -> Result<(), ClientError> {
        self.write_text(&message.to_string()).await
    }

    /// Write one message on a stream transport (nothing on HTTP).
    ///
    /// A write cannot be abandoned half way: part of a line or of a sealed
    /// frame would be on the wire, and the PQ sequence number already spent.
    /// So if the server does not take the bytes in time, the connection is
    /// given up for good instead of being left in an unknown state.
    async fn write_text(&mut self, text: &str) -> Result<(), ClientError> {
        if let Some(e) = &self.dead {
            return Err(e.clone());
        }
        let write = async {
            match &mut self.transport {
                Transport::Stdio { stdin, .. } => {
                    stdin.write_all(text.as_bytes()).await.map_err(transport)?;
                    stdin.write_all(b"\n").await.map_err(transport)?;
                    stdin.flush().await.map_err(transport)
                }
                Transport::Pq { writer, .. } => {
                    writer.send(text.as_bytes()).await.map_err(transport)
                }
                Transport::Http { .. } => Ok(()),
            }
        };
        match tokio::time::timeout(TIMEOUT, write).await {
            Ok(written) => written,
            Err(_) => {
                let e = transport(format!(
                    "the server did not accept a message within {TIMEOUT:?}; connection given up"
                ));
                self.dead = Some(e.clone());
                Err(e)
            }
        }
    }

    /// Answer a server-to-client request. This client offers no
    /// capabilities, so only ping can legitimately arrive.
    async fn answer_server_request(&mut self, request: &Value) -> Result<(), ClientError> {
        let reply = if request["method"] == "ping" {
            json!({ "jsonrpc": "2.0", "id": request["id"], "result": {} })
        } else {
            json!({ "jsonrpc": "2.0", "id": request["id"], "error": { "code": -32601, "message": "not supported by pq-cli" } })
        };
        self.write_message(&reply).await
    }

    fn keep_unclaimed(&mut self, response: Value) {
        if self.unclaimed.len() >= MAX_UNCLAIMED {
            self.unclaimed.remove(0);
        }
        self.unclaimed.push(response);
    }

    /// A response to request `id` that arrived before anyone asked for it.
    fn take_unclaimed(&mut self, id: u64) -> Option<Value> {
        let at = self
            .unclaimed
            .iter()
            .position(|r| r["id"].as_u64() == Some(id))?;
        Some(self.unclaimed.remove(at))
    }

    /// Handle one incoming message; returns the result if it answers `id`.
    async fn dispatch(
        &mut self,
        message: Value,
        id: Option<u64>,
    ) -> Result<Option<Result<Value, ClientError>>, ClientError> {
        match kind(&message) {
            Kind::Notification => self.notifications.push(message),
            Kind::ServerRequest => self.answer_server_request(&message).await?,
            Kind::Response if id.is_some() && message["id"].as_u64() == id => {
                return Ok(Some(response_result(&message)));
            }
            Kind::Response => self.keep_unclaimed(message),
        }
        Ok(None)
    }

    async fn round_trip(&mut self, message: Value, id: Option<u64>) -> Result<Value, ClientError> {
        let method = message["method"].as_str().unwrap_or_default().to_string();
        let late = || transport(format!("{method}: no response within {TIMEOUT:?}"));
        if matches!(self.transport, Transport::Http { .. }) {
            // Giving up on an HTTP exchange only drops that one connection.
            return tokio::time::timeout(TIMEOUT, self.http_round_trip(message, id))
                .await
                .map_err(|_| late())?;
        }
        self.write_message(&message).await?;
        let Some(request_id) = id else {
            return Ok(Value::Null);
        };
        if let Some(early) = self.take_unclaimed(request_id) {
            return response_result(&early);
        }
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let incoming = tokio::time::timeout_at(deadline, self.read_message())
                .await
                .map_err(|_| late())??;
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
            session,
            initialized,
            ..
        } = &mut self.transport
        else {
            return Err(transport("not http"));
        };
        let mut req = session
            .http
            .post(session.url.as_str())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(&message);
        if *initialized {
            req = req.header("MCP-Protocol-Version", PROTOCOL_VERSION);
        }
        if let Some(s) = session.id.as_deref() {
            req = req.header("Mcp-Session-Id", s);
        }
        if let Some(t) = session.token.as_deref() {
            req = req.bearer_auth(t);
        }
        let mut resp = req.send().await.map_err(transport)?;
        if let Some(s) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            session.id = Some(s.to_string());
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
            // The body of a POST answers that POST: our response, or an
            // error object without our id (e.g. HTTP 400 parse errors).
            return match kind(&body) {
                Kind::Response if body["id"].as_u64() == id || body.get("error").is_some() => {
                    response_result(&body)
                }
                _ => Err(transport(format!("HTTP {status}: unexpected body"))),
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
                mut session,
                listener,
                ..
            } => {
                // Stop reading the event stream before ending the session.
                drop(listener);
                if let Some(req) = session.delete() {
                    let _ = req.send().await;
                }
            }
        }
    }
}

/// The HTTP client for an MCP server at `url`. A proxy configured in the
/// environment is for the outside world: a server on this machine is reached
/// directly, or `http_proxy` would break every local call.
fn http_client_for(url: &str) -> reqwest::Client {
    let builder = reqwest::Client::builder();
    let builder = if is_local_url(url) {
        builder.no_proxy()
    } else {
        builder
    };
    builder.build().unwrap_or_default()
}

pub(crate) fn is_local_url(url: &str) -> bool {
    // A real URL parser: it handles case, a trailing dot, `user@host`,
    // every spelling of an IPv6 address and the whole 127.0.0.0/8 range.
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => host.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
    }
}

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
    use super::{drain_events, is_local_url};

    #[test]
    fn only_servers_on_this_machine_skip_the_proxy() {
        for local in [
            "http://127.0.0.1:8787/mcp",
            "http://localhost/mcp",
            "http://[::1]:9/mcp",
            "http://0.0.0.0:1/mcp",
            "http://LOCALHOST:1/mcp",
            "http://localhost.:1/mcp",
            "http://user@localhost:1/mcp",
            "http://[0:0:0:0:0:0:0:1]:1/mcp",
            "http://127.0.0.2:1/mcp",
        ] {
            assert!(is_local_url(local), "{local}");
        }
        for remote in [
            "http://100.64.0.7:8787/mcp",
            "https://example.com/mcp",
            "http://127.0.0.1.example.com/mcp",
            "http://localhost@example.com/mcp",
            "http:example.com/x://localhost/",
            "localhost:8787",
        ] {
            assert!(!is_local_url(remote), "{remote}");
        }
    }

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
