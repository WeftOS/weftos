//! Who the live server answers, and what a request can do to the disk.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use weftos_workflow_rvf::serve_live_rvf_world;

/// Sends one request and returns the status code.
fn send(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> u16 {
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);

    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status line in {response:?}"))
}

async fn read_discovery(path: &Path) -> Value {
    for _ in 0..200 {
        if let Ok(bytes) = std::fs::read(path) {
            return serde_json::from_slice(&bytes).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("server never wrote {}", path.display());
}

#[tokio::test]
async fn non_loopback_listen_addresses_are_refused() {
    let dir = TempDir::new().unwrap();
    for listen in ["0.0.0.0:0", "[::]:0"] {
        let rvf = dir.path().join("world.rvf");
        let err = serve_live_rvf_world(rvf.clone(), listen, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("loopback"), "{listen}: {err}");
        assert!(!rvf.exists(), "{listen} created a store before refusing");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_route_needs_the_token_and_the_bound_host() {
    let dir = TempDir::new().unwrap();
    let rvf = dir.path().join("world.rvf");
    let discovery_path = dir.path().join("world.rvf.server.json");
    let server = tokio::spawn(serve_live_rvf_world(rvf.clone(), "127.0.0.1:0", None));
    let discovery = read_discovery(&discovery_path).await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&discovery_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let victim = dir.path().join("victim.rvf");
    std::fs::write(&victim, b"precious").unwrap();
    let branch_body = json!({ "childPath": victim }).to_string();
    let live_body = json!({ "childPath": rvf }).to_string();

    tokio::task::spawn_blocking(move || {
        let addr = discovery["url"]
            .as_str()
            .unwrap()
            .trim_start_matches("http://")
            .to_string();
        let bearer = format!("Bearer {}", discovery["token"].as_str().unwrap());
        let host = [("Host", addr.as_str())];
        let good = [
            ("Host", addr.as_str()),
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/json"),
        ];

        for (method, path) in [
            ("GET", "/v1/health"),
            ("GET", "/v1/runs"),
            ("POST", "/v1/rvf/branch"),
            ("POST", "/v1/shutdown"),
            ("GET", "/no/such/route"),
        ] {
            assert_eq!(send(&addr, method, path, &host, ""), 401, "{method} {path}");
        }
        let wrong = [("Host", addr.as_str()), ("Authorization", "Bearer nope")];
        assert_eq!(send(&addr, "GET", "/v1/health", &wrong, ""), 401);
        let rebound = [
            ("Host", "attacker.example"),
            ("Authorization", bearer.as_str()),
        ];
        assert_eq!(send(&addr, "GET", "/v1/health", &rebound, ""), 403);

        assert_eq!(send(&addr, "GET", "/v1/health", &good, ""), 200);
        let branch = |body: &str| send(&addr, "POST", "/v1/rvf/branch", &good, body);
        assert_eq!(branch(&branch_body), 409);
        assert_eq!(branch(&live_body), 409);

        let search = json!({ "text": "x", "topK": u64::MAX }).to_string();
        assert_eq!(send(&addr, "POST", "/v1/rvf/search", &good, &search), 200);
        assert_eq!(send(&addr, "GET", "/v1/rvf/verify", &good, ""), 200);
        assert_eq!(send(&addr, "POST", "/v1/shutdown", &good, ""), 200);
    })
    .await
    .unwrap();

    server.await.unwrap().unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"precious");
    assert!(rvf.exists());
    assert!(!discovery_path.exists());
}
