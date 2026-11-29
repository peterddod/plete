//! A stand-in `gh` for tests, which must never reach GitHub. Std only: the
//! integration tests include this file too.
//!
//! A script answers each call from the first rule whose pattern matches its
//! arguments joined by spaces (`*` matches anything), and appends every call
//! to `calls.log`. A call no rule matches exits 1 with `fake gh: unexpected …`.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

struct Rule {
    pattern: String,
    status: i32,
    stdout: String,
    stderr: String,
}

#[derive(Default)]
pub struct FakeGh {
    rules: Vec<Rule>,
}

pub struct Installed {
    dir: PathBuf,
}

/// The pattern as a shell `case` pattern: everything is literal but `*`.
fn shell_pattern(pattern: &str) -> String {
    let mut out = String::new();
    for c in pattern.chars() {
        if c == '*' || c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
    out
}

impl FakeGh {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer calls matching `pattern` with `stdout` and exit 0.
    pub fn on(self, pattern: &str, stdout: &str) -> Self {
        self.rule(pattern, 0, stdout, "")
    }

    /// Answer calls matching `pattern` by failing with `stderr`.
    pub fn fail(self, pattern: &str, stderr: &str) -> Self {
        self.rule(pattern, 1, "", stderr)
    }

    pub fn rule(mut self, pattern: &str, status: i32, stdout: &str, stderr: &str) -> Self {
        self.rules.push(Rule {
            pattern: pattern.into(),
            status,
            stdout: stdout.into(),
            stderr: stderr.into(),
        });
        self
    }

    /// Write the script `gh` and its answers into `dir`.
    pub fn install(&self, dir: &Path) -> Installed {
        let mut script = String::from("#!/bin/sh\n");
        let _ = writeln!(script, "D='{}'", dir.display());
        // One line per call, a newline inside an argument shown as `|`.
        script.push_str("printf '%s\\n' \"$(printf '%s' \"$*\" | tr '\\n' '|')\" >> \"$D/calls.log\"\ncase \"$*\" in\n");
        for (i, rule) in self.rules.iter().enumerate() {
            std::fs::write(dir.join(format!("r{i}.out")), &rule.stdout).unwrap();
            std::fs::write(dir.join(format!("r{i}.err")), &rule.stderr).unwrap();
            let _ = writeln!(
                script,
                "{}) cat \"$D/r{i}.out\"; cat \"$D/r{i}.err\" >&2; exit {};;",
                shell_pattern(&rule.pattern),
                rule.status
            );
        }
        script.push_str("*) echo \"fake gh: unexpected $*\" >&2; exit 1;;\nesac\n");
        let gh = dir.join("gh");
        std::fs::write(&gh, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        Installed {
            dir: dir.to_path_buf(),
        }
    }
}

impl Installed {
    /// The script, to run as `gh`.
    pub fn program(&self) -> PathBuf {
        self.dir.join("gh")
    }

    /// The directory to put first on `PATH`.
    pub fn bin_dir(&self) -> &Path {
        &self.dir
    }

    /// Every call so far, as `gh` was given it.
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The calls that could change something on GitHub.
    pub fn writes(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| {
                [
                    "-X POST",
                    "-X PATCH",
                    "-X PUT",
                    "-X DELETE",
                    " create",
                    " edit",
                    " close",
                    " comment",
                    " --method",
                ]
                .iter()
                .any(|w| c.contains(w))
            })
            .collect()
    }
}
