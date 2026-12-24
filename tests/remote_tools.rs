//! Checks that a remote-control program is found while it runs. The program is this test, copied
//! under the name of one.

#![cfg(feature = "system")]

use std::process::{Command, Stdio};
use std::time::Duration;

use deskwing::system;

/// When set, this process only waits, and plays the program.
const PLAY_VARIABLE: &str = "DESKWING_PLAY_REMOTE_TOOL";

#[test]
fn finds_a_program_while_it_runs() {
    if std::env::var_os(PLAY_VARIABLE).is_some() {
        // It ends when the test closes its input, also if the test fails.
        let _ = std::io::stdin().read_line(&mut String::new());
        return;
    }

    let folder = std::env::temp_dir().join(format!("deskwing-remote-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let program = folder.join(format!("hoptodesk{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let mut child = Command::new(&program)
        .args(["--exact", "finds_a_program_while_it_runs"])
        .env(PLAY_VARIABLE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();

    let is_found = || {
        let tools = system::remote_tools().unwrap();
        let found = tools.iter().find(|tool| tool.name == "HopToDesk");
        found.is_some_and(|tool| tool.pids.contains(&child.id()))
    };
    let mut tries = 0;
    while !is_found() {
        tries += 1;
        assert!(tries < 50, "the program was not found");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(child.stdin.take());
    child.wait().unwrap();
    let left = system::remote_tools().unwrap();
    assert!(!left.iter().any(|tool| tool.pids.contains(&child.id())));
    std::fs::remove_dir_all(&folder).unwrap();
}
