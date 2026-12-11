//! Program resolution end to end (BACKEND.md §5, ADR-0030): the
//! `mock-mcp-server` started the way a configured command reaches it — by a
//! bare name on the server's own `PATH`, and on Windows through an npm shim —
//! and a refused command that never gets as far as a process.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use hub_core::downstream::{Downstream, DownstreamError, StdioSpec};
use hub_core::launch::LaunchError;

const MOCK: &str = env!("CARGO_BIN_EXE_mock-mcp-server");

/// A fresh directory per test, removed when the test ends.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mcp-hub-launch-e2e-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A copy of the mock under `relative`, keeping its executable bit.
    fn mock_at(&self, relative: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(MOCK, &path).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn spec(command: &str, path: &Path) -> StdioSpec {
    StdioSpec {
        alias: "mock".into(),
        command: command.into(),
        args: vec![],
        // The server's own PATH replaces the inherited one, and resolution
        // uses it.
        env: vec![(OsString::from("PATH"), path.as_os_str().to_owned())],
        cwd: None,
        stderr: None,
        redactor: Default::default(),
    }
}

async fn start_and_list(spec: &StdioSpec) {
    let downstream = Downstream::start(spec, None).await.expect("mock starts");
    let tools = downstream.list_tools().await.expect("tools listed");
    assert!(!tools.is_empty());
    downstream.shutdown().await;
}

#[tokio::test]
async fn a_bare_name_is_found_on_the_servers_own_path() {
    let dir = Dir::new();
    let name = if cfg!(windows) {
        "bin/mockserver.exe"
    } else {
        "bin/mockserver"
    };
    dir.mock_at(name);
    start_and_list(&spec("mockserver", &dir.0.join("bin"))).await;
}

#[tokio::test]
async fn a_missing_program_fails_before_any_process() {
    let dir = Dir::new();
    let err = match Downstream::start(&spec("no-such-server", &dir.0), None).await {
        Ok(_) => panic!("started something"),
        Err(err) => err,
    };
    assert!(
        matches!(
            &err,
            DownstreamError::Launch {
                source: LaunchError::NotFound { .. },
                ..
            }
        ),
        "{err}"
    );
    assert!(err.to_string().starts_with("[mock] "), "{err}");
}

#[cfg(windows)]
mod windows {
    use super::*;

    const EXE_SHIM: &str = include_str!("fixtures/shims/cmd-shim-exe.cmd");

    #[tokio::test]
    async fn an_npm_shim_starts_its_target_without_cmd() {
        let dir = Dir::new();
        dir.mock_at(r"npm\node_modules\mockserver\bin\mockserver.exe");
        fs::write(
            dir.0.join(r"npm\mockserver.cmd"),
            EXE_SHIM.replace(
                r"node_modules\bun\bin\bun.exe",
                r"node_modules\mockserver\bin\mockserver.exe",
            ),
        )
        .unwrap();
        start_and_list(&spec("mockserver", &dir.0.join("npm"))).await;
    }

    #[tokio::test]
    async fn a_hand_written_batch_file_is_never_run() {
        let dir = Dir::new();
        // Were it run, it would leave a marker behind.
        let marker = dir.0.join("ran");
        fs::write(
            dir.0.join("server.cmd"),
            format!("@echo off\r\necho x > \"{}\"\r\n", marker.display()),
        )
        .unwrap();
        let err = match Downstream::start(&spec("server", &dir.0), None).await {
            Ok(_) => panic!("started something"),
            Err(err) => err,
        };
        assert!(
            matches!(
                &err,
                DownstreamError::Launch {
                    source: LaunchError::Batch { .. },
                    ..
                }
            ),
            "{err}"
        );
        assert!(!marker.exists());
    }
}
