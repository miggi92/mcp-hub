//! The npm-generated `.cmd` shims the hub knows how to read instead of run
//! (ADR-0030).
//!
//! A shim is accepted only if its whole text, line endings aside, is one of the
//! templates below with nothing but the target path varying. Every template is
//! checked in as a fixture from a real install (`tests/fixtures/shims/`), and
//! the matcher accepts nothing beyond them: supporting a new one is a reviewed
//! change with its fixture, never a looser pattern.

/// What a recognised shim would have run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shim {
    /// `cmd-shim` for a script with a `node` shebang: `node.exe` from the
    /// shim's directory, else from `PATH`, runs the target.
    NodeScript {
        target: String,
        pathext: PathextRule,
    },
    /// `cmd-shim` for a target without an interpreter: the target itself runs.
    Direct { target: String },
    /// The `npx.cmd`/`npm.cmd` that ships with Node.js. It asks
    /// `npm-prefix.js` for the global prefix and prefers a globally installed
    /// npm's CLI script over the bundled one.
    NodeBundled { cli: BundledCli },
}

/// When a `cmd-shim` node shim removes `.JS` from `PATHEXT` for the child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathextRule {
    /// Current `cmd-shim`: always.
    Always,
    /// Older `cmd-shim`: only when `node` comes from `PATH`.
    WhenNodeFromPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BundledCli {
    Npx,
    Npm,
}

impl BundledCli {
    /// The script under `node_modules\npm\bin\` this shim runs.
    pub(crate) fn script(self) -> &'static str {
        match self {
            Self::Npx => "npx-cli.js",
            Self::Npm => "npm-cli.js",
        }
    }
}

/// The lines every `cmd-shim` template starts with: find the shim's own
/// directory as `%dp0%`.
const CMD_SHIM_HEAD: &str =
    "@ECHO off\nGOTO start\n:find_dp0\nSET dp0=%~dp0\nEXIT /b\n:start\nSETLOCAL\nCALL :find_dp0\n";

/// `cmd-shim`, node interpreter, `PATHEXT` trimmed on the final line.
/// Fixture: `cmd-shim-node.cmd`.
const NODE_PATHEXT_ALWAYS: (&str, &str) = (
    "\nIF EXIST \"%dp0%\\node.exe\" (\n  SET \"_prog=%dp0%\\node.exe\"\n) ELSE (\n  SET \"_prog=node\"\n)\n\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & set PATHEXT=%PATHEXT:;.JS;=;% & \"%_prog%\"  \"%dp0%\\",
    "\" %*\n",
);

/// Older `cmd-shim`, node interpreter, `PATHEXT` trimmed only in the `ELSE`
/// branch. Fixture: `cmd-shim-node-pathext-in-else.cmd`.
const NODE_PATHEXT_IN_ELSE: (&str, &str) = (
    "\nIF EXIST \"%dp0%\\node.exe\" (\n  SET \"_prog=%dp0%\\node.exe\"\n) ELSE (\n  SET \"_prog=node\"\n  SET PATHEXT=%PATHEXT:;.JS;=;%\n)\n\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\",
    "\" %*\n",
);

/// `cmd-shim` without an interpreter. Fixtures: `cmd-shim-exe.cmd`,
/// `cmd-shim-extensionless.cmd`.
const DIRECT: (&str, &str) = ("\"%dp0%\\", "\"   %*\n");

/// Node's bundled `npx.cmd`/`npm.cmd`; `{U}`/`{l}` are `NPX`/`npx` or
/// `NPM`/`npm`. Fixtures: `node-bundled-npx.cmd`, `node-bundled-npm.cmd`.
const NODE_BUNDLED: &str = ":: Created by npm, please don't edit manually.\n@ECHO OFF\n\nSETLOCAL\n\nSET \"NODE_EXE=%~dp0\\node.exe\"\nIF NOT EXIST \"%NODE_EXE%\" (\n  SET \"NODE_EXE=node\"\n)\n\nSET \"NPM_PREFIX_JS=%~dp0\\node_modules\\npm\\bin\\npm-prefix.js\"\nSET \"{U}_CLI_JS=%~dp0\\node_modules\\npm\\bin\\{l}-cli.js\"\nFOR /F \"delims=\" %%F IN ('CALL \"%NODE_EXE%\" \"%NPM_PREFIX_JS%\"') DO (\n  SET \"NPM_PREFIX_{U}_CLI_JS=%%F\\node_modules\\npm\\bin\\{l}-cli.js\"\n)\nIF EXIST \"%NPM_PREFIX_{U}_CLI_JS%\" (\n  SET \"{U}_CLI_JS=%NPM_PREFIX_{U}_CLI_JS%\"\n)\n\n\"%NODE_EXE%\" \"%{U}_CLI_JS%\" %*\n";

/// Read a batch file's text as one of the known shims, or `None`.
pub(crate) fn parse(text: &str) -> Option<Shim> {
    let text = text.replace("\r\n", "\n");

    for (cli, upper, lower) in [
        (BundledCli::Npx, "NPX", "npx"),
        (BundledCli::Npm, "NPM", "npm"),
    ] {
        if text == NODE_BUNDLED.replace("{U}", upper).replace("{l}", lower) {
            return Some(Shim::NodeBundled { cli });
        }
    }

    let body = text.strip_prefix(CMD_SHIM_HEAD)?;
    if let Some(target) = between(body, NODE_PATHEXT_ALWAYS) {
        return Some(Shim::NodeScript {
            target,
            pathext: PathextRule::Always,
        });
    }
    if let Some(target) = between(body, NODE_PATHEXT_IN_ELSE) {
        return Some(Shim::NodeScript {
            target,
            pathext: PathextRule::WhenNodeFromPath,
        });
    }
    between(body, DIRECT).map(|target| Shim::Direct { target })
}

/// The target between a template's fixed prefix and suffix, if it is a plain
/// relative path.
fn between(body: &str, (prefix, suffix): (&str, &str)) -> Option<String> {
    let target = body.strip_prefix(prefix)?.strip_suffix(suffix)?;
    plain_relative_path(target).then(|| target.to_owned())
}

/// A target is taken literally, so it may not contain anything `cmd.exe` would
/// have read as more than a path: quotes, variables, escapes, operators, a
/// drive, an empty component or a line break. `..` stays allowed, because
/// `cmd-shim` writes it for shims outside the package's own directory.
fn plain_relative_path(target: &str) -> bool {
    !target.is_empty()
        && !target.chars().any(|c| {
            c.is_control() || matches!(c, '"' | '%' | '!' | '^' | '&' | '|' | '<' | '>' | ':' | '/')
        })
        && target.split('\\').all(|component| !component.is_empty())
}

/// `%PATHEXT:;.JS;=;%`: every `;.JS;`, matched without regard to case and left
/// to right without overlap, becomes `;`.
pub(crate) fn strip_js(pathext: &str) -> String {
    const NEEDLE: &str = ";.JS;";
    let mut out = String::with_capacity(pathext.len());
    let mut rest = pathext;
    while let Some(at) = find_ignore_ascii_case(rest, NEEDLE) {
        out.push_str(&rest[..at]);
        out.push(';');
        rest = &rest[at + NEEDLE.len()..];
    }
    out.push_str(rest);
    out
}

fn find_ignore_ascii_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = include_str!("../../tests/fixtures/shims/cmd-shim-node.cmd");
    const NODE_ELSE: &str =
        include_str!("../../tests/fixtures/shims/cmd-shim-node-pathext-in-else.cmd");
    const EXE: &str = include_str!("../../tests/fixtures/shims/cmd-shim-exe.cmd");
    const EXTENSIONLESS: &str =
        include_str!("../../tests/fixtures/shims/cmd-shim-extensionless.cmd");
    const BUNDLED_NPX: &str = include_str!("../../tests/fixtures/shims/node-bundled-npx.cmd");
    const BUNDLED_NPM: &str = include_str!("../../tests/fixtures/shims/node-bundled-npm.cmd");

    #[test]
    fn every_fixture_is_recognised() {
        assert_eq!(
            parse(NODE),
            Some(Shim::NodeScript {
                target: r"node_modules\npm\bin\npx-cli.js".into(),
                pathext: PathextRule::Always,
            })
        );
        assert_eq!(
            parse(NODE_ELSE),
            Some(Shim::NodeScript {
                target: r"node_modules\yo\lib\cli.js".into(),
                pathext: PathextRule::WhenNodeFromPath,
            })
        );
        assert_eq!(
            parse(EXE),
            Some(Shim::Direct {
                target: r"node_modules\bun\bin\bun.exe".into()
            })
        );
        assert_eq!(
            parse(EXTENSIONLESS),
            Some(Shim::Direct {
                target: r"node_modules\pnpm\pnpm".into()
            })
        );
        assert_eq!(
            parse(BUNDLED_NPX),
            Some(Shim::NodeBundled {
                cli: BundledCli::Npx
            })
        );
        assert_eq!(
            parse(BUNDLED_NPM),
            Some(Shim::NodeBundled {
                cli: BundledCli::Npm
            })
        );
    }

    #[test]
    fn fixtures_are_checked_out_with_crlf() {
        // .gitattributes keeps *.cmd CRLF; the matcher must not depend on it,
        // but a fixture silently converted to LF would no longer be the file a
        // real install has.
        for fixture in [
            NODE,
            NODE_ELSE,
            EXE,
            EXTENSIONLESS,
            BUNDLED_NPX,
            BUNDLED_NPM,
        ] {
            assert!(
                fixture.contains("\r\n"),
                "fixture lost its CRLF line endings"
            );
        }
    }

    #[test]
    fn line_endings_do_not_matter() {
        assert_eq!(parse(&NODE.replace("\r\n", "\n")), parse(NODE));
    }

    #[test]
    fn anything_beyond_the_templates_is_refused() {
        let altered = [
            // An extra command after the template.
            format!("{NODE}calc.exe\r\n"),
            // A different interpreter.
            NODE.replace("_prog=node\"", "_prog=python\""),
            // Arguments between the interpreter and the target.
            NODE.replace("\"%_prog%\"  ", "\"%_prog%\" --inspect "),
            // A command smuggled into the target.
            EXE.replace("bun.exe", r#"bun.exe" & calc & "x"#),
            // Variables and absolute paths in the target.
            EXE.replace(r"node_modules\bun\bin\bun.exe", r"%TEMP%\x.exe"),
            EXE.replace(r"%dp0%\node_modules\bun\bin\bun.exe", r"C:\x.exe"),
            EXE.replace(r"node_modules\bun", r"node_modules\\bun"),
            // A bundled shim with one line changed.
            BUNDLED_NPX.replace(r#""%NPX_CLI_JS%" %*"#, r#""%NPX_CLI_JS%" --yes %*"#),
            // Upper- and lower-case names mixed up.
            BUNDLED_NPX.replace("NPX_CLI_JS=%~dp0", "NPM_CLI_JS=%~dp0"),
            // A byte-order mark.
            format!("\u{feff}{NODE}"),
            String::new(),
        ];
        let fixtures = [
            NODE,
            NODE_ELSE,
            EXE,
            EXTENSIONLESS,
            BUNDLED_NPX,
            BUNDLED_NPM,
        ];
        for text in altered {
            assert!(!fixtures.contains(&text.as_str()), "not altered:\n{text}");
            assert_eq!(parse(&text), None, "accepted:\n{text}");
        }
    }

    #[test]
    fn dot_dot_stays_allowed_in_targets() {
        let shim = EXE.replace(r"node_modules\bun\bin\bun.exe", r"..\bun\bin\bun.exe");
        assert_eq!(
            parse(&shim),
            Some(Shim::Direct {
                target: r"..\bun\bin\bun.exe".into()
            })
        );
    }

    #[test]
    fn js_leaves_pathext_like_cmd_does() {
        assert_eq!(
            strip_js(".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF"),
            ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JSE;.WSF"
        );
        assert_eq!(strip_js(".COM;.exe;.js;.CMD"), ".COM;.exe;.CMD");
        // Only between semicolons, as the batch substitution has it.
        assert_eq!(strip_js(".JS;.EXE"), ".JS;.EXE");
        assert_eq!(strip_js(".EXE;.JS"), ".EXE;.JS");
        // Left to right without overlap.
        assert_eq!(strip_js(".A;.JS;.JS;.B"), ".A;.JS;.B");
        assert_eq!(strip_js(""), "");
    }
}
