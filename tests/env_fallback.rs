//! `RUSTYFILE_*`, the names from before the rename, still configure the server.

use std::process::Command;

/// Runs the binary with only the given data directory variables. `restore`
/// against a missing directory fails and names the one it was told to use.
fn data_dir_used(vars: &[(&str, &str)]) -> String {
    let cwd = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rustydrive"))
        .args(["restore", "none.db"])
        .current_dir(cwd.path())
        .env_remove("RUSTYDRIVE_DATA_DIR")
        .env_remove("RUSTYFILE_DATA_DIR")
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    assert!(!out.status.success());
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn old_name_alone_is_read() {
    let err = data_dir_used(&[("RUSTYFILE_DATA_DIR", "old-dir")]);
    assert!(
        err.contains("data directory old-dir does not exist"),
        "{err}"
    );
}

#[test]
fn new_name_alone_is_read() {
    let err = data_dir_used(&[("RUSTYDRIVE_DATA_DIR", "new-dir")]);
    assert!(
        err.contains("data directory new-dir does not exist"),
        "{err}"
    );
}

#[test]
fn new_name_wins_over_old() {
    let err = data_dir_used(&[
        ("RUSTYFILE_DATA_DIR", "old-dir"),
        ("RUSTYDRIVE_DATA_DIR", "new-dir"),
    ]);
    assert!(
        err.contains("data directory new-dir does not exist"),
        "{err}"
    );
}
