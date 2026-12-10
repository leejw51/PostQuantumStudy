//! The HTTP listener as a program: which `Host` headers it answers
//! (`--allow-host`), and the bearer token (`--token` / `PQ_MCP_TOKEN`).
//!
//! The `Host` check protects a browser on this machine against DNS
//! rebinding. It is not access control, and the test only shows that the
//! flag does what it says.

use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

const BIN: &str = env!("CARGO_BIN_EXE_pqmcp");

/// A running `pqmcp http` on a free loopback port. Killed on drop; and
/// because of `--exit-on-stdin-close` it also stops by itself if the test
/// process dies without running the destructor.
struct Server {
    child: Child,
    addr: String,
    _dir: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(allow_hosts: &[&str], token: Option<&str>) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new(BIN);
    command
        .arg("--data-dir")
        .arg(dir.path())
        .arg("--exit-on-stdin-close");
    for host in allow_hosts {
        command.args(["--allow-host", host]);
    }
    command
        .args(["http", "--http-addr", "127.0.0.1:0"])
        // The developer's own token must not decide what is tested.
        .env_remove("PQ_MCP_TOKEN")
        .env_remove("PQSTUDY_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(token) = token {
        command.env("PQ_MCP_TOKEN", token);
    }
    let mut child = command.spawn().unwrap();
    let stderr = BufReader::new(child.stderr.take().unwrap());
    let (found, listening) = mpsc::channel();
    // Keeps reading after the address was found: a full pipe would stall
    // the server.
    std::thread::spawn(move || {
        for line in stderr.lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("pq-mcp http listening on http://") {
                let _ = found.send(rest.trim_end_matches("/mcp").to_string());
            }
        }
    });
    let addr = match listening.recv_timeout(Duration::from_secs(30)) {
        Ok(addr) => addr,
        Err(_) => {
            let _ = child.kill();
            panic!("the server did not report its address");
        }
    };
    Server {
        child,
        addr,
        _dir: dir,
    }
}

impl Server {
    fn port(&self) -> &str {
        self.addr.rsplit(':').next().unwrap()
    }

    /// POST an MCP `initialize` with the given `Host` header; the status.
    async fn initialize(&self, host: &str, bearer: Option<&str>) -> u16 {
        let mut request = reqwest::Client::builder().no_proxy().build().unwrap()
            .post(format!("http://{}/mcp", self.addr))
            .timeout(Duration::from_secs(30))
            .header("Host", host)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"host-test","version":"0"}}}"#,
            );
        if let Some(token) = bearer {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        request.send().await.unwrap().status().as_u16()
    }
}

#[tokio::test]
async fn allow_host_adds_a_name_and_nothing_else() {
    let server = start(&["box.test"], None);
    let port = server.port().to_string();

    // Loopback names always work.
    assert_eq!(
        server.initialize(&format!("127.0.0.1:{port}"), None).await,
        200
    );
    assert_eq!(
        server.initialize(&format!("localhost:{port}"), None).await,
        200
    );
    // The allowed name, with the port a real client sends.
    let allowed = server.initialize(&format!("box.test:{port}"), None).await;
    assert_ne!(allowed, 403);
    assert_eq!(allowed, 200);
    // Any other name is refused.
    for other in ["other.test", "box.test.evil.example", "xbox.test"] {
        assert_eq!(
            server.initialize(&format!("{other}:{port}"), None).await,
            403,
            "{other}"
        );
    }
    assert_eq!(server.initialize("other.test", None).await, 403);
}

#[tokio::test]
async fn without_allow_host_only_loopback_names_are_answered() {
    let server = start(&[], None);
    let port = server.port().to_string();
    assert_eq!(
        server.initialize(&format!("box.test:{port}"), None).await,
        403
    );
    assert_eq!(server.initialize("box.test", None).await, 403);
    assert_eq!(
        server.initialize(&format!("127.0.0.1:{port}"), None).await,
        200
    );
}

#[tokio::test]
async fn token_from_the_environment_is_required() {
    let server = start(&[], Some("s3cret-token"));
    let host = format!("127.0.0.1:{}", server.port());
    assert_eq!(server.initialize(&host, None).await, 401);
    assert_eq!(server.initialize(&host, Some("wrong")).await, 401);
    assert_eq!(
        server
            .initialize(&host, Some("s3cret-token-and-more"))
            .await,
        401
    );
    assert_eq!(server.initialize(&host, Some("s3cret-token")).await, 200);
    // The token does not replace the Host check.
    assert_eq!(
        server.initialize("box.test", Some("s3cret-token")).await,
        403
    );
    // /health carries no secret and needs no token.
    let health = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://{}/health", server.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status().as_u16(), 200);
}

/// With no token in the environment and none on the command line, the
/// listener asks for none (the documented default on loopback).
#[tokio::test]
async fn no_token_means_no_authentication() {
    let server = start(&[], None);
    let host = format!("127.0.0.1:{}", server.port());
    assert_eq!(server.initialize(&host, None).await, 200);
}
