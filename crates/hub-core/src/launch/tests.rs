use std::fs;
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// A fresh directory per test, removed when the test ends.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mcp-hub-launch-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Create a file (and its parents), executable on unix.
    fn file(&self, relative: &str, contents: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn sub(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn env_with_path(dirs: &[&Path]) -> Vec<(OsString, OsString)> {
    let path = std::env::join_paths(dirs).unwrap();
    let mut env = vec![(OsString::from("PATH"), path)];
    if cfg!(windows) {
        env.push((
            "PATHEXT".into(),
            ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC".into(),
        ));
    }
    env
}

/// Never asked: a test that reaches it fails.
struct NoPrefix;

impl NpmPrefix for NoPrefix {
    fn global_prefix(&self, _: &Path, _: &Path) -> Option<PathBuf> {
        panic!("npm-prefix.js must not run here");
    }
}

const EXE_NAME: &str = if cfg!(windows) { "tool.exe" } else { "tool" };

#[test]
fn an_empty_command_is_refused() {
    assert!(matches!(
        resolve("", &[], &NoPrefix),
        Err(LaunchError::Empty)
    ));
}

#[test]
fn relative_paths_are_refused() {
    for command in ["./tool", "bin/tool", "../tool"] {
        assert!(
            matches!(
                resolve(command, &[], &NoPrefix),
                Err(LaunchError::Relative { .. })
            ),
            "{command}"
        );
    }
}

#[test]
fn a_bare_name_is_found_on_path() {
    let dir = Dir::new();
    let bin = dir.sub("bin");
    let tool = dir.file(&format!("bin/{EXE_NAME}"), "");
    let launch = resolve("tool", &env_with_path(&[&bin]), &NoPrefix).unwrap();
    assert_eq!(launch, Launch::plain(tool));
}

#[test]
fn the_first_path_directory_wins() {
    let dir = Dir::new();
    let (a, b) = (dir.sub("a"), dir.sub("b"));
    let first = dir.file(&format!("a/{EXE_NAME}"), "");
    dir.file(&format!("b/{EXE_NAME}"), "");
    let launch = resolve("tool", &env_with_path(&[&a, &b]), &NoPrefix).unwrap();
    assert_eq!(launch.program, first);
}

#[test]
fn a_missing_program_is_reported_by_name() {
    let dir = Dir::new();
    let empty = dir.sub("empty");
    let err = resolve("nothere", &env_with_path(&[&empty]), &NoPrefix).unwrap_err();
    assert!(matches!(&err, LaunchError::NotFound { command } if command == "nothere"));
    assert!(err.to_string().contains("absolute path"), "{err}");
}

#[test]
fn without_path_nothing_is_found() {
    assert!(matches!(
        resolve("tool", &[], &NoPrefix),
        Err(LaunchError::NotFound { .. })
    ));
}

#[test]
fn an_absolute_path_runs_as_given() {
    let dir = Dir::new();
    let tool = dir.file(EXE_NAME, "");
    let launch = resolve(tool.to_str().unwrap(), &[], &NoPrefix).unwrap();
    assert_eq!(launch, Launch::plain(tool));
}

#[test]
fn a_missing_absolute_path_is_reported() {
    let dir = Dir::new();
    let gone = dir.0.join(EXE_NAME);
    assert!(matches!(
        resolve(gone.to_str().unwrap(), &[], &NoPrefix),
        Err(LaunchError::Missing { .. })
    ));
}

#[test]
fn the_childs_own_path_is_searched_not_the_hubs() {
    // The env passed in is the child's whole environment; the hub's own PATH
    // plays no part.
    let dir = Dir::new();
    let bin = dir.sub("bin");
    dir.file(&format!("bin/{EXE_NAME}"), "");
    assert!(resolve("tool", &[], &NoPrefix).is_err());
    assert!(resolve("tool", &env_with_path(&[&bin]), &NoPrefix).is_ok());
}

#[cfg(unix)]
#[test]
fn files_without_the_execute_bit_are_skipped() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new();
    let (a, b) = (dir.sub("a"), dir.sub("b"));
    let plain = dir.file("a/tool", "");
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
    let runnable = dir.file("b/tool", "");
    let launch = resolve("tool", &env_with_path(&[&a, &b]), &NoPrefix).unwrap();
    assert_eq!(launch.program, runnable);
}

// ---- Windows: PATHEXT and shims (ADR-0030) --------------------------------

#[cfg(windows)]
mod windows {
    use super::*;
    use std::cell::RefCell;

    /// Answers with a fixed prefix and records what it was asked.
    struct FixedPrefix {
        answer: Option<PathBuf>,
        asked: RefCell<Vec<(PathBuf, PathBuf)>>,
    }

    impl FixedPrefix {
        fn new(answer: Option<PathBuf>) -> Self {
            Self {
                answer,
                asked: RefCell::new(Vec::new()),
            }
        }
    }

    impl NpmPrefix for FixedPrefix {
        fn global_prefix(&self, node: &Path, script: &Path) -> Option<PathBuf> {
            self.asked
                .borrow_mut()
                .push((node.to_owned(), script.to_owned()));
            self.answer.clone()
        }
    }

    const NODE: &str = include_str!("../../tests/fixtures/shims/cmd-shim-node.cmd");
    const NODE_ELSE: &str =
        include_str!("../../tests/fixtures/shims/cmd-shim-node-pathext-in-else.cmd");
    const EXE: &str = include_str!("../../tests/fixtures/shims/cmd-shim-exe.cmd");
    const EXTENSIONLESS: &str =
        include_str!("../../tests/fixtures/shims/cmd-shim-extensionless.cmd");
    const BUNDLED_NPX: &str = include_str!("../../tests/fixtures/shims/node-bundled-npx.cmd");

    const PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC";
    const TRIMMED: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JSE;.WSF;.WSH;.MSC";

    fn pathext_override(launch: &Launch) -> Option<String> {
        launch
            .env
            .iter()
            .find(|(k, _)| k == "PATHEXT")
            .map(|(_, v)| v.to_str().unwrap().to_owned())
    }

    #[test]
    fn pathext_order_decides_within_a_directory() {
        let dir = Dir::new();
        let bin = dir.sub("bin");
        let exe = dir.file("bin/tool.exe", "");
        dir.file("bin/tool.cmd", "not a shim");
        let launch = resolve("tool", &env_with_path(&[&bin]), &NoPrefix).unwrap();
        assert_eq!(launch.program, exe);
    }

    #[test]
    fn a_name_with_a_known_extension_is_taken_as_is() {
        let dir = Dir::new();
        let bin = dir.sub("bin");
        dir.file("bin/tool.exe", "");
        dir.file("bin/tool.exe.cmd", "not a shim");
        let launch = resolve("tool.EXE", &env_with_path(&[&bin]), &NoPrefix).unwrap();
        // No extension appended, so the decoy tool.exe.cmd is not reached.
        assert_eq!(launch.program, bin.join("tool.EXE"));
    }

    #[test]
    fn a_dotted_name_still_gets_extensions() {
        let dir = Dir::new();
        let bin = dir.sub("bin");
        let exe = dir.file("bin/python3.13.exe", "");
        let launch = resolve("python3.13", &env_with_path(&[&bin]), &NoPrefix).unwrap();
        assert_eq!(launch.program, exe);
    }

    #[test]
    fn the_extensionless_unix_script_npm_also_installs_is_ignored() {
        let dir = Dir::new();
        let bin = dir.sub("bin");
        dir.file("bin/tool", "#!/bin/sh\n");
        dir.file("node_modules/tool/tool.exe", "");
        dir.file(
            "bin/tool.cmd",
            &EXE.replace(
                r"node_modules\bun\bin\bun.exe",
                r"..\node_modules\tool\tool.exe",
            ),
        );
        let launch = resolve("tool", &env_with_path(&[&bin]), &NoPrefix).unwrap();
        assert_eq!(
            launch.program,
            bin.join("..")
                .join("node_modules")
                .join("tool")
                .join("tool.exe")
        );
        assert!(launch.program.is_file());
    }

    #[test]
    fn pathext_defaults_when_unset() {
        let dir = Dir::new();
        let bin = dir.sub("bin");
        let exe = dir.file("bin/tool.exe", "");
        let env = vec![(OsString::from("Path"), bin.into_os_string())];
        assert_eq!(resolve("tool", &env, &NoPrefix).unwrap().program, exe);
    }

    #[test]
    fn script_files_are_refused() {
        let dir = Dir::new();
        for name in ["tool.ps1", "tool.js", "tool.vbs", "tool.lnk", "tool.com"] {
            let path = dir.file(name, "");
            let err = resolve(path.to_str().unwrap(), &[], &NoPrefix).unwrap_err();
            assert!(matches!(err, LaunchError::NotExe { .. }), "{name}: {err}");
            assert!(err.to_string().contains("node.exe with the script path"));
        }
    }

    #[test]
    fn a_js_found_through_pathext_is_refused() {
        let dir = Dir::new();
        let bin = dir.sub("bin");
        dir.file("bin/tool.js", "");
        assert!(matches!(
            resolve("tool", &env_with_path(&[&bin]), &NoPrefix),
            Err(LaunchError::NotExe { .. })
        ));
    }

    #[test]
    fn a_hand_written_batch_file_is_refused() {
        let dir = Dir::new();
        let path = dir.file("tool.cmd", "@echo off\r\nnode server.js %*\r\n");
        let err = resolve(path.to_str().unwrap(), &[], &NoPrefix).unwrap_err();
        assert!(matches!(err, LaunchError::Batch { .. }), "{err}");
        let bat = dir.file("tool.bat", NODE);
        // A shim's text in a .bat is still a shim: cmd-shim only writes .cmd,
        // but the contents are what is checked.
        assert!(!matches!(
            resolve(bat.to_str().unwrap(), &[], &NoPrefix),
            Err(LaunchError::Batch { .. })
        ));
    }

    #[test]
    fn a_node_shim_runs_its_script_with_node_next_to_it() {
        let dir = Dir::new();
        let node = dir.file("node.exe", "");
        let script = dir.file(r"node_modules\npm\bin\npx-cli.js", "");
        let shim = dir.file("npx.cmd", NODE);
        let env = env_with_path(&[]);
        let launch = resolve(shim.to_str().unwrap(), &env, &NoPrefix).unwrap();
        assert_eq!(launch.program, node);
        assert_eq!(launch.leading_args, vec![script.into_os_string()]);
        assert_eq!(launch.shim.as_deref(), Some(shim.as_path()));
        assert_eq!(pathext_override(&launch).as_deref(), Some(TRIMMED));
    }

    #[test]
    fn a_node_shim_falls_back_to_node_on_path() {
        let dir = Dir::new();
        let node_dir = dir.sub("nodejs");
        let node = dir.file(r"nodejs\node.exe", "");
        let bin = dir.sub("npm");
        dir.file(r"npm\node_modules\npm\bin\npx-cli.js", "");
        dir.file(r"npm\npx.cmd", NODE);
        let launch = resolve("npx", &env_with_path(&[&bin, &node_dir]), &NoPrefix).unwrap();
        assert_eq!(launch.program, node);
        assert_eq!(pathext_override(&launch).as_deref(), Some(TRIMMED));
    }

    #[test]
    fn the_older_template_trims_pathext_only_for_node_from_path() {
        let dir = Dir::new();
        dir.file(r"node_modules\yo\lib\cli.js", "");
        let shim = dir.file("yo.cmd", NODE_ELSE);
        let node_dir = dir.sub("nodejs");
        dir.file(r"nodejs\node.exe", "");

        let from_path = resolve(
            shim.to_str().unwrap(),
            &env_with_path(&[&node_dir]),
            &NoPrefix,
        )
        .unwrap();
        assert_eq!(pathext_override(&from_path).as_deref(), Some(TRIMMED));

        dir.file("node.exe", "");
        let local = resolve(
            shim.to_str().unwrap(),
            &env_with_path(&[&node_dir]),
            &NoPrefix,
        )
        .unwrap();
        assert_eq!(local.program, dir.0.join("node.exe"));
        assert_eq!(pathext_override(&local), None);
    }

    #[test]
    fn node_is_looked_up_without_js_in_pathext() {
        // With .JS trimmed, a node.js file earlier on PATH is not node.
        let dir = Dir::new();
        let decoy = dir.sub("decoy");
        dir.file(r"decoy\node.js", "");
        let node_dir = dir.sub("nodejs");
        let node = dir.file(r"nodejs\node.exe", "");
        dir.file(r"node_modules\x\cli.js", "");
        let shim = dir.file(
            "x.cmd",
            &NODE.replace(r"node_modules\npm\bin\npx-cli.js", r"node_modules\x\cli.js"),
        );
        let env = vec![
            (
                OsString::from("PATH"),
                std::env::join_paths([&decoy, &node_dir]).unwrap(),
            ),
            // .JS before .EXE: without the trim, node.js would win.
            (OsString::from("PATHEXT"), ".COM;.JS;.EXE;.CMD".into()),
        ];
        let launch = resolve(shim.to_str().unwrap(), &env, &NoPrefix).unwrap();
        assert_eq!(launch.program, node);
        assert_eq!(pathext_override(&launch).as_deref(), Some(".COM;.EXE;.CMD"));
    }

    #[test]
    fn a_node_shim_without_node_is_refused() {
        let dir = Dir::new();
        dir.file(r"node_modules\npm\bin\npx-cli.js", "");
        let shim = dir.file("npx.cmd", NODE);
        let empty = dir.sub("empty");
        assert!(matches!(
            resolve(shim.to_str().unwrap(), &env_with_path(&[&empty]), &NoPrefix),
            Err(LaunchError::NodeNotFound { .. })
        ));
    }

    #[test]
    fn node_on_path_must_be_an_exe() {
        let dir = Dir::new();
        dir.file(r"node_modules\npm\bin\npx-cli.js", "");
        let shim = dir.file("npx.cmd", NODE);
        let node_dir = dir.sub("nodejs");
        // A node.cmd, as some version managers install.
        dir.file(r"nodejs\node.cmd", "");
        assert!(matches!(
            resolve(
                shim.to_str().unwrap(),
                &env_with_path(&[&node_dir]),
                &NoPrefix
            ),
            Err(LaunchError::NodeNotExe { .. })
        ));
    }

    #[test]
    fn a_shim_whose_target_is_gone_is_refused() {
        let dir = Dir::new();
        dir.file("node.exe", "");
        let shim = dir.file("npx.cmd", NODE);
        let err = resolve(shim.to_str().unwrap(), &env_with_path(&[]), &NoPrefix).unwrap_err();
        assert!(
            matches!(err, LaunchError::ShimTargetMissing { .. }),
            "{err}"
        );
    }

    #[test]
    fn an_exe_shim_runs_its_target() {
        let dir = Dir::new();
        let target = dir.file(r"node_modules\bun\bin\bun.exe", "");
        let shim = dir.file("bun.cmd", EXE);
        let launch = resolve(shim.to_str().unwrap(), &[], &NoPrefix).unwrap();
        assert_eq!(launch.program, target);
        assert!(launch.leading_args.is_empty());
        assert!(launch.env.is_empty());
        assert_eq!(launch.shim.as_deref(), Some(shim.as_path()));
    }

    #[test]
    fn a_shim_with_an_extensionless_target_is_refused() {
        let dir = Dir::new();
        dir.file(r"node_modules\pnpm\pnpm", "");
        let shim = dir.file("pnpm.cmd", EXTENSIONLESS);
        let err = resolve(shim.to_str().unwrap(), &[], &NoPrefix).unwrap_err();
        assert!(matches!(err, LaunchError::ShimTarget { .. }), "{err}");
    }

    #[test]
    fn nodes_bundled_npx_prefers_a_global_npm() {
        let dir = Dir::new();
        let node = dir.file(r"nodejs\node.exe", "");
        dir.file(r"nodejs\node_modules\npm\bin\npx-cli.js", "");
        let prefix_js = dir.file(r"nodejs\node_modules\npm\bin\npm-prefix.js", "");
        let shim = dir.file(r"nodejs\npx.cmd", BUNDLED_NPX);
        let global = dir.file(r"global\node_modules\npm\bin\npx-cli.js", "");

        let prefix = FixedPrefix::new(Some(dir.0.join("global")));
        let launch = resolve(shim.to_str().unwrap(), &env_with_path(&[]), &prefix).unwrap();
        assert_eq!(launch.program, node);
        assert_eq!(launch.leading_args, vec![global.into_os_string()]);
        assert!(
            launch.env.is_empty(),
            "the bundled shim leaves PATHEXT alone"
        );
        assert_eq!(*prefix.asked.borrow(), vec![(node, prefix_js)]);
    }

    #[test]
    fn nodes_bundled_npx_falls_back_to_its_own_npm() {
        let dir = Dir::new();
        dir.file(r"nodejs\node.exe", "");
        let bundled = dir.file(r"nodejs\node_modules\npm\bin\npx-cli.js", "");
        dir.file(r"nodejs\node_modules\npm\bin\npm-prefix.js", "");
        let shim = dir.file(r"nodejs\npx.cmd", BUNDLED_NPX);
        let nowhere = dir.sub("global-without-npm");

        for answer in [None, Some(nowhere)] {
            let prefix = FixedPrefix::new(answer);
            let launch = resolve(shim.to_str().unwrap(), &env_with_path(&[]), &prefix).unwrap();
            assert_eq!(launch.leading_args, vec![bundled.clone().into_os_string()]);
        }
    }

    #[test]
    fn nodes_bundled_npx_needs_one_of_the_two_scripts() {
        let dir = Dir::new();
        dir.file(r"nodejs\node.exe", "");
        let shim = dir.file(r"nodejs\npx.cmd", BUNDLED_NPX);
        let err = resolve(shim.to_str().unwrap(), &env_with_path(&[]), &NoPrefix).unwrap_err();
        assert!(
            matches!(err, LaunchError::ShimTargetMissing { .. }),
            "{err}"
        );
    }

    #[test]
    fn the_real_prefix_lookup_runs_node_without_a_shell() {
        // Needs a real node; skipped where there is none.
        let env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        let Ok(node) = find_program("node", &env) else {
            eprintln!("node not on PATH; skipping");
            return;
        };
        let dir = Dir::new();
        let answer = dir.sub("prefix");
        let script = dir.file(
            "prefix.js",
            &format!(
                "console.log(';ignored'); console.log({:?});",
                answer.to_str().unwrap()
            ),
        );
        // A cold node on a busy CI runner, with the rest of the suite running
        // beside it and a virus scanner looking at node.exe, can take longer
        // than the production timeout; this test is about the answer, not the
        // deadline (the hang below covers that).
        let run = RunNpmPrefix {
            timeout: std::time::Duration::from_secs(120),
            ..RunNpmPrefix::new(env, Some(dir.0.clone()))
        };
        assert_eq!(run.global_prefix(&node, &script), Some(answer));

        let hang = dir.file("hang.js", "setInterval(() => {}, 1000);");
        let run = RunNpmPrefix {
            timeout: std::time::Duration::from_millis(300),
            ..run
        };
        assert_eq!(run.global_prefix(&node, &hang), None);
    }

    #[test]
    fn unknown_paths_in_path_are_skipped() {
        // Empty and relative PATH entries would mean the current directory.
        let dir = Dir::new();
        let bin = dir.sub("bin");
        let exe = dir.file(r"bin\tool.exe", "");
        let mut search = OsString::from(";.;relative;");
        search.push(bin.as_os_str());
        let env = vec![
            (OsString::from("PATH"), search),
            (OsString::from("PATHEXT"), PATHEXT.into()),
        ];
        assert_eq!(resolve("tool", &env, &NoPrefix).unwrap().program, exe);
    }
}
