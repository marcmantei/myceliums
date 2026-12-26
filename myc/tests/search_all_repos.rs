//! `myc search --all-repos` and `search_code` with `repo_id: "*"` (#221).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn run(program: &str, data: &Path, dir: &Path, args: &[&str], input: &str) -> String {
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("MYCELIUMS_DATA_DIR", data)
        // Never the developer's home: some code paths derive paths from HOME.
        .env("HOME", data)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{program} {args:?} failed\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn myc(data: &Path, dir: &Path, args: &[&str]) -> String {
    run(env!("CARGO_BIN_EXE_myc"), data, dir, args, "")
}

/// A git repository `name` with one source file, analyzed.
fn repository(data: &Path, root: &Path, name: &str, source: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.ts"), source).unwrap();
    let git = |args: &[&str]| run("git", data, &dir, args, "");
    git(&["init", "-q"]);
    git(&["add", "."]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    git(&[&who[..], &["commit", "-q", "-m", "first"]].concat());
    myc(data, &dir, &["analyze", ".", "--skip-embeddings"]);
    dir
}

/// Where the index of the repository `name` lies.
fn index_of(data: &Path, name: &str) -> PathBuf {
    let registry = std::fs::read_to_string(data.join("repos.json")).unwrap();
    let registry: serde_json::Value = serde_json::from_str(&registry).unwrap();
    let repos = registry["repos"].as_object().unwrap();
    let (id, _) = repos.iter().find(|(_, repo)| repo["name"] == name).unwrap();
    data.join("data").join(id)
}

/// The repository names and the symbols of the hits, in order.
fn hits(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace().skip(1);
            let (id, symbol) = (words.next()?, words.next()?);
            line.contains("[score:").then(|| {
                let name = id.rsplit_once('-').unwrap().0;
                (name.to_string(), symbol.to_string())
            })
        })
        .collect()
}

#[test]
fn a_search_over_all_repositories_names_the_repository_of_every_hit() {
    let data = tempfile::tempdir().unwrap();
    // Not a dot-directory: discovery skips hidden directories.
    let root = tempfile::Builder::new().prefix("repos").tempdir().unwrap();
    let (data, root) = (data.path(), root.path());
    let shop = repository(
        data,
        root,
        "shop",
        "export function setCookie(name: string) {}\nexport function order() {}\n",
    );
    repository(
        data,
        root,
        "blog",
        "export function readCookie(name: string) {}\nexport function post() {}\n",
    );
    // A second checkout of the shop holds the same code once more.
    run(
        "git",
        data,
        &shop,
        &["worktree", "add", "-q", "../shop-next"],
        "",
    );
    myc(
        data,
        &root.join("shop-next"),
        &["analyze", ".", "--skip-embeddings"],
    );
    // A repository that is gone.
    let old = repository(data, root, "old", "export function dropCookie() {}\n");
    std::fs::remove_dir_all(old).unwrap();

    let output = myc(data, root, &["search", "cookie", "--all-repos"]);
    assert!(output.contains("in 2 repositories"), "{output}");
    let mut found = hits(&output);
    found.sort();
    let hit = |repo: &str, symbol: &str| (repo.to_string(), symbol.to_string());
    assert_eq!(found, [hit("blog", "readCookie"), hit("shop", "setCookie")]);

    let calls = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_code","arguments":{"query":"cookie","repo_id":"*"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search_code","arguments":{"query":"cookie","repo_id":"*","mode":"semantic"}}}"#,
    ];
    let output = run(
        env!("CARGO_BIN_EXE_myc"),
        data,
        root,
        &["mcp"],
        &(calls.join("\n") + "\n"),
    );
    let answer = |id: u64| {
        output
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|message| message["id"] == id)
            .unwrap_or_else(|| panic!("no answer {id} in {output}"))
    };
    let answered = answer(2);
    let text = answered["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("Searched 2 repositories"), "{text}");
    for line in ["Function setCookie", "Function readCookie"] {
        assert!(text.contains(line), "{text}");
    }
    assert!(answer(3)["error"]["message"]
        .as_str()
        .unwrap()
        .contains("searches by keywords"));

    // The index of the main checkout is lost: its worktree answers.
    std::fs::remove_dir_all(index_of(data, "shop")).unwrap();
    let output = myc(data, root, &["search", "cookie", "--all-repos"]);
    let mut found = hits(&output);
    found.sort();
    assert_eq!(
        found,
        [hit("blog", "readCookie"), hit("shop-next", "setCookie")]
    );
}
