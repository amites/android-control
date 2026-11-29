//! Tests that set environment variables run in a process of their own: the variables are process-wide, and other
//! tests read the same ones (`ANDROID_CONTROL_VIEWER_PORT`, `ANDROID_CONTROL_URL`…) while they run in parallel. The
//! test is entered twice: in the test run it starts this very executable on that one test with the worker marker
//! set, and there it runs its body.

use std::process::Command;

const WORKER: &str = "ACTL_TEST_OWN_PROCESS";

/// Whether this process is the one `test` was started in by [`rerun`]
pub fn is_worker(test: &str) -> bool {
    std::env::var(WORKER).is_ok_and(|v| v == test)
}

/// Runs `test` (its full name, `tests::name`) again in a process of its own and checks that it passed
pub fn rerun(test: &str) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(WORKER, test)
        .output()
        .unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{test} in a process of its own ({}):\n{}{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
