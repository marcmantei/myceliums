//! `myc analyze` with a SCIP index (#219): `data/scip-project` with the index
//! that scip-typescript 0.6.2 wrote for it.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn myc(data: &Path, project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_myc"))
        .args(args)
        .current_dir(project)
        .env("MYCELIUMS_DATA_DIR", data)
        // Never the developer's home: some code paths derive paths from HOME.
        .env("HOME", data)
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::null())
        .output()
        .expect("run myc")
}

fn stdout(data: &Path, project: &Path, args: &[&str]) -> String {
    let out = myc(data, project, args);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "myc {args:?} failed\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

/// What the analysis says about SCIP, and the methods `run` calls.
fn analyze(data: &Path, project: &Path, options: &[&str]) -> (Option<String>, Vec<&'static str>) {
    let mut args = vec!["analyze", ".", "--skip-embeddings", "--no-git-check"];
    args.extend(options);
    let summary = stdout(data, project, &args);
    let scip = summary.lines().find_map(|line| {
        let (label, said) = line.split_once(':')?;
        (label.trim() == "SCIP").then(|| said.trim().to_string())
    });
    let query = "MATCH (a)-[:CALLS]->(b) WHERE a.name = 'run' RETURN b.qualified_name";
    let callees = stdout(data, project, &["query", query]);
    let methods = ["Store.load", "Disk.load"];
    let called = methods.into_iter().filter(|m| callees.contains(m));
    (scip, called.collect())
}

#[test]
fn a_call_only_the_compiler_can_follow() {
    let data = tempfile::tempdir().unwrap();
    // Not a dot-directory: discovery skips hidden directories.
    let project = tempfile::Builder::new().prefix("proj").tempdir().unwrap();
    let (data, project) = (data.path(), project.path());
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/scip-project");
    std::fs::create_dir(project.join("src")).unwrap();
    for file in ["src/app.ts", "src/store.ts", "index.scip"] {
        std::fs::copy(sources.join(file), project.join(file)).unwrap();
    }

    // `open(Store)` returns a `T`, and two classes have a `load`.
    assert_eq!(analyze(data, project, &[]), (None, vec![]));

    let compiled = (Some("names of 2 files".to_string()), vec!["Store.load"]);
    assert_eq!(
        analyze(data, project, &["--scip", "index.scip"]),
        compiled,
        "an index that is given is read, however fresh the analysis is"
    );

    std::fs::write(
        project.join(".myceliums.toml"),
        "[analysis]\nscip = [\"index.scip\"]\n",
    )
    .unwrap();
    assert_eq!(analyze(data, project, &["--force"]), compiled);

    let app = std::fs::read_to_string(project.join("src/app.ts")).unwrap();
    std::fs::write(project.join("src/app.ts"), format!("// Opens it.\n{app}")).unwrap();
    let (scip, called) = analyze(data, project, &["--force"]);
    assert_eq!(
        scip.as_deref(),
        Some("names of 1 file; 1 changed since they were indexed, resolved without it: src/app.ts")
    );
    assert!(called.is_empty(), "{called:?}");
}

#[test]
fn an_index_that_does_not_exist_is_an_error() {
    let (data, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let args = ["analyze", ".", "--no-git-check", "--scip", "missing.scip"];
    let out = myc(data.path(), project.path(), &args);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("SCIP index does not exist: missing.scip"),
        "{stderr}"
    );
}
