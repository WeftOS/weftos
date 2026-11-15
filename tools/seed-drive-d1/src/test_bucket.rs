//! A std-only loopback bucket for tests that must run on every platform (Windows included): objects are served over
//! 127.0.0.1 and reached through the real `Gcs` client with `urls:<file>` auth (a JSON map of object key to URL, no token).
//! Read-only for the client, which is all the drive needs (it seals locally; the seed controller publishes). The test
//! publishes new heads by calling `publish` again. Shared by the in-process tests and `tests/process_drive.rs`.
#![allow(dead_code)]
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use weftos_seed_store::common::{shake_bytes, Ent, Loc, Tree};
use weftos_seed_store::gcs::{gz, HeadDoc, Manifest};

pub struct Bucket {
    objs: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    pub port: u16,
}

/// The id of the n-th manifest a test publishes (64 hex characters, as the store names them).
pub fn id_of(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn pack_of(id: &str) -> String {
    format!("p-{}", &id[..6])
}

pub fn start() -> Bucket {
    let objs: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let shared = objs.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let objs = shared.clone();
            std::thread::spawn(move || serve(s, objs));
        }
    });
    Bucket { objs, port }
}

fn serve(s: std::net::TcpStream, objs: Arc<Mutex<BTreeMap<String, Vec<u8>>>>) {
    let Ok(rs) = s.try_clone() else { return };
    let (mut r, mut s) = (BufReader::new(rs), s);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let path = line.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
        let mut range = None;
        loop {
            let mut h = String::new();
            if r.read_line(&mut h).unwrap_or(0) == 0 {
                return;
            }
            let h = h.trim().to_string();
            if h.is_empty() {
                break;
            }
            if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                if let Some((a, b)) = v.split_once('-') {
                    range = Some((a.parse::<usize>().unwrap_or(0), b.parse::<usize>().unwrap_or(0)));
                }
            }
        }
        let _ = std::io::copy(&mut r.by_ref().take(0), &mut std::io::sink());
        let obj = objs.lock().unwrap().get(&path).cloned();
        match obj {
            None => {
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            }
            Some(d) => {
                let (code, body) = match range {
                    Some((a, b)) if a < d.len() => ("206 Partial Content", &d[a..=b.min(d.len() - 1)]),
                    _ => ("200 OK", &d[..]),
                };
                let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nx-goog-generation: 1\r\n\r\n", body.len());
                let _ = s.write_all(body);
            }
        }
    }
}

impl Bucket {
    /// Publish a full manifest named `id_of(n)` (`files`: path, bytes, mode; `links`: path, target) and move `head/master` to it.
    pub fn publish(&self, n: u8, files: &[(&str, &[u8], u32)], links: &[(&str, &str)]) {
        let id = id_of(n);
        let (mut pack, mut tree, mut locs) = (Vec::new(), Tree::new(), BTreeMap::new());
        for (p, b, mode) in files {
            let h = shake_bytes(&[b]);
            locs.entry(h.clone()).or_insert_with(|| {
                let off = pack.len() as u64;
                pack.extend_from_slice(b);
                Loc { pack: pack_of(&id), off, len: b.len() as u64 }
            });
            tree.insert(p.to_string(), Ent { mode: *mode, size: b.len() as u64, hash: h, link: None });
        }
        for (p, t) in links {
            tree.insert(p.to_string(), Ent { mode: 0o777, size: t.len() as u64, hash: String::new(), link: Some(t.to_string()) });
        }
        let m = Manifest { v: 1, id: id.clone(), kind: "full".into(), tree, locs, psize: BTreeMap::from([(pack_of(&id), pack.len() as u64)]), ..Default::default() };
        let mf = gz(&serde_json::to_vec(&m).unwrap());
        let h = HeadDoc { v: 1, head: id.clone(), manifest: format!("manifest/{id}"), manifest_sha: shake_bytes(&[&mf]), manifest_bytes: mf.len() as u64, seq: n as u64, ..Default::default() };
        let mut o = self.objs.lock().unwrap();
        o.insert(format!("packs/{}", pack_of(&id)), pack);
        o.insert(format!("manifest/{id}"), mf);
        o.insert("head/master".to_string(), serde_json::to_vec(&h).unwrap()); // last: a reader never sees a head without its manifest
    }

    /// Write the `urls:` file under `dir` for the heads `ids` (the head object is always included) and return its path.
    pub fn urls_file(&self, dir: &Path, ids: &[u8]) -> PathBuf {
        let mut keys = vec!["head/master".to_string()];
        for n in ids {
            let id = id_of(*n);
            keys.push(format!("manifest/{id}"));
            keys.push(format!("packs/{}", pack_of(&id)));
        }
        let urls: BTreeMap<String, String> = keys.into_iter().map(|k| (k.clone(), format!("http://127.0.0.1:{}/{k}", self.port))).collect();
        let f = dir.join("urls.json");
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(&f, serde_json::to_vec(&urls).unwrap()).unwrap();
        f
    }
}
