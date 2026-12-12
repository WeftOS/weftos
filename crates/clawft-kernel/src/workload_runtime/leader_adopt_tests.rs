//! Adoption of a surviving leader: what is read from the kernel and the checks on
//! it. The adapter adopting, refusing and stopping a real orphan is in
//! `tests_leader_adopt`.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::*;

fn has_proc() -> bool {
    Path::new("/proc/self/stat").exists()
}

macro_rules! require_proc {
    () => {
        if !has_proc() {
            eprintln!("skipped: adoption reads /proc, which this platform lacks");
            return;
        }
    };
}

// ---- what is read -------------------------------------------------------------

#[test]
fn the_stat_line_is_read_past_a_command_name_with_spaces_and_parentheses() {
    let stat =
        "123 (tapestry (x) y) S 1 123 123 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 3 0 987654 12345 6";
    assert_eq!(parse_stat(stat), Some(('S', 123, 987_654)));
    assert_eq!(parse_stat("123 (short) S 1"), None);
    assert_eq!(parse_stat("no parenthesis"), None);
}

#[test]
fn the_real_and_effective_uid_are_read_from_the_status_body() {
    assert_eq!(
        parse_uids("Name:\tx\nUid:\t1000\t1001\t1000\t1000\nGid:\t5"),
        Some((1000, 1001))
    );
    assert_eq!(parse_uids("Name:\tx\n"), None);
}

#[test]
fn this_process_reads_back_as_itself() {
    require_proc!();
    let me = i32::try_from(std::process::id()).unwrap();
    let info = read_proc(me).unwrap();
    assert_eq!(info.uid, std::fs::metadata("/proc/self").unwrap().uid());
    assert_ne!(info.state, 'Z');
    assert!(info.started > 0 && info.pgid > 0);
    assert_eq!(
        info.exe,
        std::fs::canonicalize(std::env::current_exe().unwrap()).ok()
    );
    assert!(read_proc(i32::MAX).is_err(), "no such process");
}

// ---- the checks ---------------------------------------------------------------

const PID: i32 = 4242;

fn leader_info() -> ProcInfo {
    ProcInfo {
        exe: Some("/opt/t/tapestry".into()),
        uid: 1000,
        euid: 1000,
        pgid: PID,
        state: 'S',
        started: 77,
        argv: [
            "/opt/t/tapestry",
            "agent",
            "leader",
            "--no-exit-on-disconnect",
        ]
        .map(String::from)
        .to_vec(),
        env: HashMap::from([
            ("TAPESTRY_PRINCIPAL".to_string(), "mathew".to_string()),
            (
                "TAPESTRY_HOME".to_string(),
                "/rt/leaders/leader-mathew/home".to_string(),
            ),
            (
                "TAPESTRY_LEADER_SOCKET".to_string(),
                "/rt/leaders/leader-mathew/leader.sock".to_string(),
            ),
        ]),
    }
}

fn expect() -> Expect<'static> {
    Expect {
        binary: Path::new("/opt/t/tapestry"),
        allowlisted: true,
        uid: 1000,
        principal: "mathew",
        home: Path::new("/rt/leaders/leader-mathew/home"),
        socket: Path::new("/rt/leaders/leader-mathew/leader.sock"),
    }
}

fn refusal(info: &ProcInfo, want: &Expect<'_>) -> String {
    verify(PID, info, want).unwrap_err()
}

#[test]
fn a_process_that_matches_everything_verifies() {
    verify(PID, &leader_info(), &expect()).unwrap();
}

#[test]
fn every_mismatch_is_refused_and_named() {
    let ok = leader_info;
    let mut i = ok();
    i.exe = Some("/usr/bin/python3".into());
    assert!(refusal(&i, &expect()).contains("allowlisted binary"));
    let mut i = ok();
    i.exe = None;
    assert!(refusal(&i, &expect()).contains("cannot be resolved"));
    // The right path, but not on the allowlist.
    let mut w = expect();
    w.allowlisted = false;
    assert!(refusal(&ok(), &w).contains("allowlisted binary"));
    for (real, effective) in [(1001, 1000), (1000, 0)] {
        let mut i = ok();
        (i.uid, i.euid) = (real, effective);
        assert!(
            refusal(&i, &expect()).contains("expected uid 1000"),
            "{real}/{effective}"
        );
    }
    let mut i = ok();
    i.pgid = 1;
    assert!(refusal(&i, &expect()).contains("process group"));
    let mut i = ok();
    i.argv.push("--relay-on-demand".into());
    assert!(refusal(&i, &expect()).contains("command line"));
    let mut i = ok();
    i.state = 'Z';
    assert!(refusal(&i, &expect()).contains("zombie"));
    for (name, value) in [
        ("TAPESTRY_PRINCIPAL", "someone-else"),
        ("TAPESTRY_HOME", "/rt/leaders/leader-other/home"),
        ("TAPESTRY_LEADER_SOCKET", "/elsewhere/leader.sock"),
    ] {
        let mut i = ok();
        i.env.insert(name.into(), value.into());
        assert!(refusal(&i, &expect()).contains(name), "{name}");
        i.env.remove(name);
        assert!(refusal(&i, &expect()).contains("(unset)"), "{name} unset");
    }
    let own = i32::try_from(std::process::id()).unwrap();
    assert!(
        verify(own, &ok(), &expect())
            .unwrap_err()
            .contains("the daemon itself")
    );
}
