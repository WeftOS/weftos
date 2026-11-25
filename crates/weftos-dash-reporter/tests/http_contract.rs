//! Legacy HTTP node-API client (feature `http-heartbeat`) against a mock control
//! plane: heartbeat, 409 on a re-sent final, 403 terminal, rotate 413 vs 400.
//! Not the publish path; kept so the contract stays tested.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use weftos_dash_reporter::http::actions::ActionBook;
use weftos_dash_reporter::http::client::{ControlPlane, Heartbeat, ResultAck, RotateError};
use weftos_dash_reporter::http::token::Token;

type Route = dyn Fn(&str, &str) -> (u16, String) + Send + Sync;

/// A one-request-per-connection HTTP/1.1 mock; records `(path, body)`.
struct Mock {
    url: String,
    seen: Arc<Mutex<Vec<(String, String)>>>,
}

fn mock(route: Box<Route>) -> Mock {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", l.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rec = seen.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let mut r = BufReader::new(s.try_clone().expect("clone"));
            let mut line = String::new();
            if r.read_line(&mut line).is_err() {
                continue;
            }
            let path = line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let mut len = 0usize;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            let body = String::from_utf8_lossy(&body).into_owned();
            let (status, answer) = route(&path, &body);
            rec.lock().expect("lock").push((path, body));
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    Mock { url, seen }
}

fn token() -> Token {
    Token::parse(&format!("wft_{}", "ab".repeat(32))).expect("token")
}

fn cp(m: &Mock) -> ControlPlane {
    ControlPlane::new(&m.url, Duration::from_secs(5)).expect("client")
}

#[test]
fn heartbeat_ok_403_and_413_map_to_outcomes() {
    let m = mock(Box::new(|_, body: &str| {
        let v: Value = serde_json::from_str(body).unwrap_or_default();
        match v["report"]["host"].as_str() {
            Some("gone") => (403, "{}".into()),
            Some("big") => (413, "{}".into()),
            _ => (200, r#"{"ok":true,"actions":[]}"#.into()),
        }
    }));
    let c = cp(&m);
    let body = |h: &str| json!({"node_id": "0b7c3a9e-1111-4222-8333-444455556666", "installation_id": "vsrgrp", "report": {"host": h}});
    assert!(matches!(
        c.heartbeat(&token(), &body("vsrgrp")),
        Heartbeat::Accepted(_)
    ));
    assert_eq!(c.heartbeat(&token(), &body("gone")), Heartbeat::Forbidden);
    assert_eq!(c.heartbeat(&token(), &body("big")), Heartbeat::TooLarge);
    assert_eq!(m.seen.lock().expect("lock")[0].0, "/api/nodes/heartbeat");
}

#[test]
fn a_409_on_a_resent_final_drops_it_from_the_unacked_queue() {
    let finals = Arc::new(Mutex::new(0u32));
    let f = finals.clone();
    let m = mock(Box::new(move |_, body: &str| {
        if body.contains("running") {
            return (200, "{}".into());
        }
        let mut n = f.lock().expect("lock");
        *n += 1;
        // First final: the 200 is "lost" (502). Re-send: already terminal, 409.
        if *n == 1 {
            (502, "{}".into())
        } else {
            (409, "{}".into())
        }
    }));
    let c = cp(&m);
    let mut book = ActionBook::default();
    book.ingest(r#"{"actions":[{"id":"5f1c2d3e-0000-4000-8000-000000000001","kind":"install"}]}"#);
    let t = token();
    let p = book.process(&mut |id, s, r| c.action_result(&t, id, s, r));
    assert_eq!(p.unacked, 1);
    let p = book.process(&mut |id, s, r| c.action_result(&t, id, s, r));
    assert_eq!((p.already_accepted, p.unacked), (1, 0));
    assert_eq!(
        *finals.lock().expect("lock"),
        2,
        "final re-sent once, action not re-run"
    );
    assert_eq!(
        c.action_result(&t, "x", "failed", None),
        ResultAck::Conflict
    );
}

#[test]
fn rotate_413_and_400_are_distinct_and_200_returns_the_new_token() {
    let m = mock(Box::new(|_, body: &str| {
        let v: Value = serde_json::from_str(body).unwrap_or_default();
        match v["node_id"].as_str() {
            Some("too-big") => (413, "{}".into()),
            Some("bad") => (400, "{}".into()),
            Some("gone") => (403, "{}".into()),
            _ => (200, json!({"token": format!("wft_{}", "cd".repeat(32)), "node_id": "n", "rotated_at": "t"}).to_string()),
        }
    }));
    let c = cp(&m);
    assert_eq!(
        c.rotate(&token(), "too-big"),
        Err(RotateError::BodyTooLarge(21))
    );
    assert_eq!(c.rotate(&token(), "bad"), Err(RotateError::Malformed));
    assert_eq!(c.rotate(&token(), "gone"), Err(RotateError::Forbidden));
    let before = m.seen.lock().expect("lock").len();
    assert_eq!(
        c.rotate_raw(&token(), vec![b' '; 2000]),
        Err(RotateError::BodyTooLarge(2000))
    );
    assert_eq!(
        m.seen.lock().expect("lock").len(),
        before,
        "an oversize body is refused before sending"
    );
    let new = c
        .rotate(&token(), "0b7c3a9e-1111-4222-8333-444455556666")
        .expect("rotated");
    assert_ne!(new, token());
}
