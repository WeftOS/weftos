//! A verified-free join against a loopback bucket (std HTTP server + `urls:` auth), run on every platform:
//! the same test checks that a Windows host loads a normal bucket and refuses one it cannot place.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use weftos_seed_store::common::{shake_bytes, Ent, Loc, Tree};
use weftos_seed_store::gcs::{gz, Gcs, HeadDoc, Manifest};
use weftos_seed_store::gcsflow::join_verified;

fn scratch(n: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wsl-loop-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// key -> bytes, served as GET (with Range) over 127.0.0.1.
fn serve(objs: Arc<BTreeMap<String, Vec<u8>>>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let objs = objs.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut s = s;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let path = line.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                    let mut range = None;
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        let h = h.trim().to_string();
                        if h.is_empty() {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                            let (a, b) = v.split_once('-').unwrap();
                            range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                        }
                    }
                    let _ = std::io::copy(&mut r.by_ref().take(0), &mut std::io::sink());
                    match objs.get(&path) {
                        None => {
                            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                        }
                        Some(d) => {
                            let (code, body) = match range {
                                Some((a, b)) => ("206 Partial Content", &d[a..=b.min(d.len() - 1)]),
                                None => ("200 OK", &d[..]),
                            };
                            let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nx-goog-generation: 1\r\n\r\n", body.len());
                            let _ = s.write_all(body);
                        }
                    }
                }
            });
        }
    });
    port
}

/// A bucket with one full manifest: `files` are (path, bytes, mode); `links` are (path, target).
fn bucket(files: &[(&str, &[u8], u32)], links: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
    let mut pack = Vec::new();
    let mut tree = Tree::new();
    let mut locs = BTreeMap::new();
    for (p, b, mode) in files {
        let h = shake_bytes(&[b]);
        locs.entry(h.clone()).or_insert_with(|| {
            let off = pack.len() as u64;
            pack.extend_from_slice(b);
            Loc { pack: "p0".into(), off, len: b.len() as u64 }
        });
        tree.insert(p.to_string(), Ent { mode: *mode, size: b.len() as u64, hash: h, link: None });
    }
    for (p, t) in links {
        tree.insert(p.to_string(), Ent { mode: 0o777, size: 0, hash: String::new(), link: Some(t.to_string()) });
    }
    let id = "ab".repeat(32);
    let m = Manifest { v: 1, id: id.clone(), kind: "full".into(), tree, locs, psize: BTreeMap::from([("p0".to_string(), pack.len() as u64)]), ..Default::default() };
    let mf = gz(&serde_json::to_vec(&m).unwrap());
    let h = HeadDoc { v: 1, head: id.clone(), manifest: format!("manifest/{id}"), manifest_sha: shake_bytes(&[&mf]), manifest_bytes: mf.len() as u64, seq: 1, ..Default::default() };
    let mut o = BTreeMap::new();
    o.insert("head/master".to_string(), serde_json::to_vec(&h).unwrap());
    o.insert(format!("manifest/{id}"), mf);
    o.insert("packs/p0".to_string(), pack);
    o
}

fn join(name: &str, objs: BTreeMap<String, Vec<u8>>) -> (Result<serde_json::Value, String>, PathBuf) {
    let d = scratch(name);
    let keys: Vec<String> = objs.keys().cloned().collect();
    let port = serve(Arc::new(objs));
    let urls: BTreeMap<String, String> = keys.iter().map(|k| (k.clone(), format!("http://127.0.0.1:{port}/{k}"))).collect();
    let uf = d.join("urls.json");
    std::fs::write(&uf, serde_json::to_vec(&urls).unwrap()).unwrap();
    let g = Gcs::new("loopback", &format!("urls:{}", uf.display())).unwrap();
    let r = join_verified(&g, &d.join("cache"), &d.join("out"), &[], 4, None).map_err(|e| e.to_string());
    (r, d)
}

fn read(d: &Path, p: &str) -> Vec<u8> {
    std::fs::read(d.join("out").join(p)).unwrap()
}

#[test]
fn a_plain_bucket_joins_on_every_platform() {
    let (r, d) = join("plain", bucket(&[("README.md", b"hello\n", 0o644), ("src/lib.rs", b"fn main() {}\n", 0o644), ("bin/run.sh", b"#!/bin/sh\n", 0o755), ("src/copy.rs", b"fn main() {}\n", 0o644)], &[]));
    let v = r.expect("join");
    assert_eq!(v["tree_files"], 4);
    assert_eq!(read(&d, "README.md"), b"hello\n");
    assert_eq!(read(&d, "src/lib.rs"), b"fn main() {}\n");
    assert_eq!(read(&d, "src/copy.rs"), b"fn main() {}\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(d.join("out/bin/run.sh")).unwrap().permissions().mode() & 0o111, 0o111, "exec bit kept on unix");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_symlink_entry_is_made_on_unix_and_refused_on_windows() {
    let (r, d) = join("link", bucket(&[("a.txt", b"x", 0o644)], &[("l", "a.txt")]));
    if cfg!(windows) {
        let e = r.expect_err("windows must refuse a symlink entry");
        assert!(e.contains("symlink entry"), "{e}");
    } else {
        r.expect("join");
        assert_eq!(std::fs::read_link(d.join("out/l")).unwrap().to_string_lossy(), "a.txt");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn windows_refuses_unplaceable_paths_before_writing_anything() {
    let (r, d) = join("badpath", bucket(&[("ok.txt", b"1", 0o644), ("dir/aux.txt", b"2", 0o644), ("Readme", b"3", 0o644), ("README", b"4", 0o644)], &[]));
    if cfg!(windows) {
        let e = r.expect_err("windows must refuse");
        assert!(e.contains("aux.txt") && e.contains("README"), "{e}");
        assert!(!d.join("out/ok.txt").exists(), "nothing placed after a refusal");
    } else {
        r.expect("unix places them all");
        assert_eq!(read(&d, "dir/aux.txt"), b"2");
    }
    let _ = std::fs::remove_dir_all(&d);
}
