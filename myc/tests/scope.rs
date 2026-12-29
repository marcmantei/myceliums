//! `myc scope` (#221): what it counts is what `myc analyze` indexes.

use std::path::Path;
use std::process::{Command, Stdio};

fn myc(data: &Path, project: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_myc"))
        .args(args)
        .current_dir(project)
        .env("MYCELIUMS_DATA_DIR", data)
        // Never the developer's home: some code paths derive paths from HOME.
        .env("HOME", data)
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::null())
        .output()
        .expect("run myc");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "myc {args:?} failed\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

/// The number of files `myc analyze` says it indexed.
fn analyzed(data: &Path, project: &Path) -> u64 {
    let args = [
        "analyze",
        ".",
        "--skip-embeddings",
        "--no-git-check",
        "--force",
    ];
    myc(data, project, &args)
        .lines()
        .find_map(|line| line.trim().strip_prefix("Files:")?.trim().parse().ok())
        .expect("the summary names the files")
}

fn scope(data: &Path, project: &Path, options: &[&str]) -> serde_json::Value {
    let mut args = vec!["scope", ".", "--json"];
    args.extend(options);
    serde_json::from_str(&myc(data, project, &args)).unwrap()
}

fn git(project: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(project)
        .status()
        .expect("run git");
    assert!(status.success());
}

/// A project with everything that an analysis leaves out or should.
fn project() -> tempfile::TempDir {
    // Not a dot-directory: discovery skips hidden directories.
    let dir = tempfile::Builder::new().prefix("proj").tempdir().unwrap();
    let write = |path: &str, content: &[u8]| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(".gitignore", b"/coverage/\n");
    write("go.mod", b"module shop\n");
    write("src/order.ts", b"export function order() {}\n");
    write(
        "src/order.test.ts",
        b"import { order } from './order';\norder();\n",
    );
    write("src/api.pb.go", b"package api\n");
    write("README.md", b"# Shop\n");
    write(
        "notes.ipynb",
        br#"{"cells": [], "metadata": {}, "nbformat": 4}"#,
    );
    write("coverage/order.js", b"order();\n");
    write("coverage/lcov/sorter.js", b"sort();\n");
    write("vendor/lib/lib.go", b"package lib\n");
    write("tests/fixtures/broken.ts", b"function (\n");
    // Left out by a rule.
    write("src/empty.ts", b"");
    write("src/jquery.min.js", b"a();\n");
    write("src/binary.ts", &[0xff, 0xfe, 0x00]);
    write("src/large.ts", "a();\n".repeat(250_000).as_bytes());
    write(
        "src/long.ts",
        format!("a('{}');\n", "x".repeat(200_000)).as_bytes(),
    );
    write("node_modules/lib/index.js", b"lib();\n");
    git(dir.path(), &["init", "-q"]);
    dir
}

#[test]
fn it_counts_what_an_analysis_indexes_and_proposes_what_to_leave_out() {
    let data = tempfile::tempdir().unwrap();
    let project = project();
    let (data, project) = (data.path(), project.path());

    let before = scope(data, project, &[]);
    assert_eq!(before["file_count"], analyzed(data, project));
    let role = |path: &str| {
        let files = before["files"].as_array().unwrap();
        let file = files.iter().find(|file| file["path"] == path);
        file.map(|file| file["role"].as_str().unwrap().to_string())
    };
    assert_eq!(role("src/order.ts").as_deref(), Some("code"));
    assert_eq!(role("src/order.test.ts").as_deref(), Some("test"));
    assert_eq!(role("src/api.pb.go").as_deref(), Some("generated"));
    assert_eq!(role("vendor/lib/lib.go").as_deref(), Some("third-party"));
    assert_eq!(role("tests/fixtures/broken.ts").as_deref(), Some("fixture"));
    assert_eq!(role("src/empty.ts"), None);
    assert_eq!(
        before["left_out"],
        serde_json::json!({
            "binary file (not UTF-8)": ["src/binary.ts"],
            "line too long": ["src/long.ts"],
            "minified/bundled": ["src/jquery.min.js"],
            "oversized file": ["src/large.ts"],
        })
    );
    let proposed: Vec<(&str, &str, u64)> = before["exclusions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["pattern"].as_str().unwrap(),
                e["reason"].as_str().unwrap(),
                e["files"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        proposed,
        [
            ("coverage/**", "git-ignored", 2),
            ("tests/fixtures/**", "fixtures", 1),
            ("vendor/**", "third-party", 1),
        ]
    );
    // It only read.
    assert!(!project.join(".myceliums.toml").exists());

    let written = scope(data, project, &["--write"]);
    assert_eq!(written["written"].as_array().unwrap().len(), 3);
    let after = scope(data, project, &["--write"]);
    assert_eq!(after["exclusions"], serde_json::json!([]));
    assert_eq!(after["written"], serde_json::json!([]));
    assert_eq!(after["file_count"], analyzed(data, project));
    assert_eq!(
        after["file_count"].as_u64().unwrap() + 4,
        before["file_count"].as_u64().unwrap()
    );
}
