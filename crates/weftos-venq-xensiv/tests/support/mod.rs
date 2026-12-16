//! Fakes shared by the integration tests: arduino-router, kernel daemon and
//! an MQTT broker. All sockets live in a per-test tempdir / 127.0.0.1:0.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Notify;
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::task::JoinHandle;
use weftos_venq_xensiv::msgpack::{self, Value};

pub const PACK: &str = r#"[{"bn":"urn:dev:weftos:venq:xensiv:","bt":70,"n":"seq","v":12},{"n":"co2","u":"ppm","v":1166},{"n":"co2_age","u":"s","v":10},{"n":"temp","u":"Cel","v":25.75},{"n":"rh","u":"%RH","v":44.0},{"n":"accel","u":"g","vs":"0.020,0.854,0.522"},{"n":"presence","vb":true},{"n":"direction","vs":"departing"},{"n":"mic_level","u":"dBFS","v":-41.1}]"#;

pub fn sock(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

pub fn notify(method: &str, param: &str) -> Value {
    Value::Array(vec![
        Value::Int(2),
        Value::Str(method.into()),
        Value::Array(vec![Value::Str(param.into())]),
    ])
}

/// Fake arduino-router. Answers `$/register` (or fails the first one when
/// `conflict`), then, once `gate` (if any) is notified, sends `frames`, then
/// drains until EOF. Returns every frame the cog sent.
pub fn fake_router(path: &Path, conflict: bool, gate: Option<Arc<Notify>>, frames: Vec<Value>) -> JoinHandle<Vec<Value>> {
    let listener = UnixListener::bind(path).expect("bind router socket");
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut got = Vec::new();
        let mut buf = Vec::new();
        let mut registered = 0;
        let mut sent = false;
        loop {
            while let Some((v, used)) = msgpack::decode(&buf).unwrap() {
                buf.drain(..used);
                if let Some([Value::Int(0), id, Value::Str(m), _]) = v.as_array()
                    && m == "$/register"
                {
                    let err = if conflict {
                        Value::Array(vec![Value::Int(1), Value::Str("method already registered".into())])
                    } else {
                        Value::Nil
                    };
                    let reply = Value::Array(vec![Value::Int(1), id.clone(), err, Value::Nil]);
                    s.write_all(&msgpack::to_vec(&reply)).await.unwrap();
                    registered += 1;
                    if conflict {
                        // keep draining until the cog hangs up: closing with unread
                        // data would reset the connection and lose our reply
                        got.push(v);
                        let mut sink = [0u8; 4096];
                        while s.read(&mut sink).await.unwrap_or(0) > 0 {}
                        return got;
                    }
                }
                got.push(v);
            }
            if registered == 2 && !sent {
                sent = true;
                if let Some(g) = &gate {
                    g.notified().await;
                }
                for f in &frames {
                    s.write_all(&msgpack::to_vec(f)).await.unwrap();
                }
            }
            let mut chunk = [0u8; 4096];
            let n = s.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                return got;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    })
}

/// One MQTT packet the fake broker saw.
#[derive(Debug, Clone, PartialEq)]
pub enum Mqtt {
    Connect { client_id: String, flags: u8, keepalive: u16, will: Option<(String, Vec<u8>)>, has_user: bool },
    Publish { topic: String, payload: Vec<u8>, retain: bool },
    PingReq,
    Disconnect,
}

async fn read_packet(s: &mut tokio::net::TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut b = [0u8; 1];
    s.read_exact(&mut b).await.ok()?;
    let mut len = 0usize;
    let mut mult = 1;
    loop {
        let mut e = [0u8; 1];
        s.read_exact(&mut e).await.ok()?;
        len += usize::from(e[0] & 0x7f) * mult;
        if e[0] & 0x80 == 0 {
            break;
        }
        mult *= 128;
    }
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).await.ok()?;
    Some((b[0], body))
}

fn take_str(b: &[u8], at: &mut usize) -> Vec<u8> {
    let n = usize::from(u16::from_be_bytes([b[*at], b[*at + 1]]));
    let v = b[*at + 2..*at + 2 + n].to_vec();
    *at += 2 + n;
    v
}

/// Fake anonymous MQTT broker: serves one connection, ACKs CONNECT, records
/// packets, returns them when the client disconnects/EOFs. The returned
/// `Notify` is signalled when a PUBLISH whose topic starts with
/// `watch_prefix` arrives (a stored permit, so late waiters still see it).
pub async fn fake_broker(watch_prefix: &'static str) -> (String, JoinHandle<Vec<Mqtt>>, Arc<Notify>) {
    let seen_it = Arc::new(Notify::new());
    let signal = seen_it.clone();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let h = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut seen = Vec::new();
        while let Some((hdr, body)) = read_packet(&mut s).await {
            match hdr >> 4 {
                1 => {
                    let mut at = 0;
                    let _proto = take_str(&body, &mut at);
                    let (level, flags) = (body[at], body[at + 1]);
                    assert_eq!(level, 4);
                    let keepalive = u16::from_be_bytes([body[at + 2], body[at + 3]]);
                    at += 4;
                    let client_id = String::from_utf8(take_str(&body, &mut at)).unwrap();
                    let will = (flags & 0x04 != 0).then(|| {
                        let t = String::from_utf8(take_str(&body, &mut at)).unwrap();
                        (t, take_str(&body, &mut at))
                    });
                    seen.push(Mqtt::Connect { client_id, flags, keepalive, will, has_user: flags & 0xc0 != 0 });
                    s.write_all(&[0x20, 2, 0, 0]).await.unwrap();
                }
                3 => {
                    let mut at = 0;
                    let topic = String::from_utf8(take_str(&body, &mut at)).unwrap();
                    if topic.starts_with(watch_prefix) {
                        signal.notify_one();
                    }
                    seen.push(Mqtt::Publish { topic, payload: body[at..].to_vec(), retain: hdr & 1 == 1 });
                }
                12 => {
                    seen.push(Mqtt::PingReq);
                    s.write_all(&[0xd0, 0]).await.unwrap();
                }
                14 => {
                    seen.push(Mqtt::Disconnect);
                    break;
                }
                other => panic!("unexpected MQTT packet type {other}"),
            }
        }
        seen
    });
    (addr, h, seen_it)
}

/// Every `ipc.publish` request envelope the fake kernel received.
pub type Published = std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>;

/// Fake kernel daemon. Records every `ipc.publish` request's params; answers
/// `ipc.subscribe_stream` with an ack then `stream_lines`, and holds it open.
/// Abort the returned handle to stop it.
pub fn fake_kernel(path: &Path, stream_lines: Vec<String>) -> (JoinHandle<()>, Published) {
    let listener = UnixListener::bind(path).expect("bind kernel socket");
    let published: Published = Default::default();
    let p = published.clone();
    let h = tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(kernel_conn(s, p.clone(), stream_lines.clone()));
        }
    });
    (h, published)
}

async fn kernel_conn(s: UnixStream, published: Published, lines: Vec<String>) {
    let (rd, mut wr) = s.into_split();
    let mut rd = BufReader::new(rd);
    let mut line = String::new();
    while rd.read_line(&mut line).await.unwrap_or(0) > 0 {
        let req: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        line.clear();
        match req["method"].as_str() {
            Some("ipc.publish") => {
                published.lock().unwrap().push(req.clone());
                wr.write_all(b"{\"ok\":true,\"result\":{\"published\":true}}\n").await.unwrap();
            }
            Some("ipc.subscribe_stream") => {
                wr.write_all(b"{\"ok\":true,\"result\":{\"streaming\":true}}\n").await.unwrap();
                for l in &lines {
                    wr.write_all(format!("{l}\n").as_bytes()).await.unwrap();
                }
                // hold the stream open until the client goes away
                let mut sink = String::new();
                let _ = rd.read_line(&mut sink).await;
                return;
            }
            _ => wr.write_all(b"{\"ok\":false,\"error\":\"unknown method\"}\n").await.unwrap(),
        }
    }
}

pub struct RunResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub fn spawn_cog(args: &[&str]) -> tokio::process::Child {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_weftos-venq-xensiv"));
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    cmd.spawn().expect("spawn cog")
}

/// Wait for the child (30 s cap) and collect its output.
pub async fn finish(child: tokio::process::Child) -> RunResult {
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .expect("cog did not exit in 30 s")
        .unwrap();
    RunResult {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Run the binary with `args`, killing it after 30 s.
pub async fn run_cog(args: &[&str]) -> RunResult {
    finish(spawn_cog(args)).await
}

/// Send SIGTERM to a child (via `kill`, since std has no signal API).
pub async fn sigterm(child: &tokio::process::Child) {
    let pid = child.id().expect("child still running").to_string();
    let st = tokio::process::Command::new("kill").args(["-TERM", &pid]).status().await.unwrap();
    assert!(st.success());
}
