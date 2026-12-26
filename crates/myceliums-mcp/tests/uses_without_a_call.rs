//! What runs a function without calling it shows up in the answers (#220): a
//! function handed over as a value, a component in JSX, a test block that is
//! in no function. Every tool that follows calls is asked over a real MCP
//! session about one small project.
//!
//! This binary owns its data directory, so it may analyze.

use myceliums_mcp::{AnalyzeParams, MyceliumsMcp, Toolsets};
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService};
use rmcp::ServiceExt;
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Stdio};

type Client = RunningService<RoleClient, ()>;

const BOARD: &str = r#"import { format } from "./format";

export function Card(props: any) {
  return null;
}

export function Board(rows: string[]) {
  const lines = rows.map(format);
  return <Card lines={lines} />;
}

export function forgotten(): void {}
"#;

const FORMAT: &str = r#"export function format(row: string): string {
  return trim(row);
}

function trim(row: string): string {
  return row;
}
"#;

const BOARD_TEST: &str = r#"import { Board } from "./board";

test("shows every row", () => {
  expect(Board(["a"])).toBeDefined();
});
"#;

/// Line 8 of `board.tsx`, in `Board`.
const DIFF: &str = "diff --git a/src/board.tsx b/src/board.tsx\n\
                    --- a/src/board.tsx\n+++ b/src/board.tsx\n\
                    @@ -8,1 +8,1 @@\n\
                    -  const lines = rows.map(format);\n\
                    +  const lines = rows.map(format).sort();\n";

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

async fn connect() -> Client {
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = MyceliumsMcp::new()
            .into_router_with_toolsets_for_test(&Toolsets::all())
            .serve(server_io)
            .await
            .expect("server starts");
        let _ = running.waiting().await;
    });
    ().serve(client_io).await.expect("client connects")
}

async fn call(client: &Client, tool: &str, args: Value) -> (String, Option<Value>) {
    let Value::Object(args) = args else {
        panic!("arguments must be an object");
    };
    let result = client
        .call_tool(CallToolRequestParams::new(tool.to_string()).with_arguments(args))
        .await
        .expect("no protocol error");
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert_ne!(result.is_error, Some(true), "{tool}: {text}");
    (text, result.structured_content)
}

#[tokio::test]
async fn every_walk_follows_uses_without_a_call() {
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("MYCELIUMS_DATA_DIR", data.path());
    std::env::set_var("HOME", data.path());
    let projects = tempfile::tempdir().unwrap();
    let project = projects.path().join("board");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/board.tsx"), BOARD).unwrap();
    std::fs::write(project.join("src/format.ts"), FORMAT).unwrap();
    std::fs::write(project.join("src/board.test.ts"), BOARD_TEST).unwrap();
    git(&project, &["init", "-q"]);
    git(&project, &["add", "."]);
    git(&project, &["commit", "-q", "-m", "init"]);
    let project = project.canonicalize().unwrap();
    let repo = myceliums_core::analyzer::repo_id_from_path(&project);
    MyceliumsMcp::new()
        .analyze_for_test(AnalyzeParams {
            path: project.to_string_lossy().into_owned(),
            skip_embeddings: Some(true),
            ..Default::default()
        })
        .await
        .expect("analyze");
    let client = connect().await;

    // ── find_callers: the function that hands it over, then the test file ─
    let args = json!({"repo_id": repo, "symbol_name": "format", "depth": 3});
    let (callers, _) = call(&client, "find_callers", args.clone()).await;
    assert!(
        callers.contains("2 callers of format up to depth 3:"),
        "{callers}"
    );
    assert!(
        callers.contains("src/board.tsx\n  Board Function :7-10 (value, line 8)\n"),
        "{callers}"
    );
    assert!(
        callers.contains(
            "src/board.test.ts\n  board.test.ts File :4 [depth 2 via Board] (top-level, line 4)\n"
        ),
        "{callers}"
    );
    let mut args = args;
    args["detail"] = json!("full");
    let (callers, _) = call(&client, "find_callers", args).await;
    let callers: Value = serde_json::from_str(&callers).unwrap();
    assert_eq!(callers["callers"][0]["resolved"], "value");
    assert_eq!(callers["callers"][0]["used_line"], 8);
    assert_eq!(callers["callers"][1]["kind"], "File");
    assert_eq!(callers["callers"][1]["file_path"], "src/board.test.ts");

    // ── explain_symbol, trace_flow ───────────────────────────────────────
    let args = json!({"repo_id": repo, "symbol_name": "Board"});
    let (board, _) = call(&client, "explain_symbol", args).await;
    assert!(
        board.contains("Callers (1): board.test.ts (top-level, line 4)"),
        "{board}"
    );
    assert!(board.contains("Card (component, line 9)"), "{board}");
    let args = json!({"repo_id": repo, "from_symbol": "Board", "to_symbol": "trim"});
    let (flow, _) = call(&client, "trace_flow", args).await;
    assert!(
        flow.contains("-> format (Function) src/format.ts:1 (value, line 8)"),
        "{flow}"
    );

    // ── impact_of_change: of a symbol, of a diff ─────────────────────────
    let args = json!({"repo_id": repo, "symbol_name": "format", "depth": 2});
    let (impact, _) = call(&client, "impact_of_change", args).await;
    assert!(
        impact.contains("2 dependents (1 direct) in 2 files"),
        "{impact}"
    );
    assert!(
        impact.contains("board.test.ts File :4 [depth 2 via Board] (top-level)"),
        "{impact}"
    );
    let args = json!({"repo_id": repo, "diff": DIFF, "depth": 1});
    let (impact, _) = call(&client, "impact_of_change", args).await;
    for line in [
        "src/board.test.ts (File) src/board.test.ts [user 1]",
        "Card (Function) src/board.tsx [used 1]",
    ] {
        assert!(impact.contains(line), "{line}: {impact}");
    }
    let args = json!({"repo_id": repo, "diff": DIFF});
    let (review, _) = call(&client, "get_review_context", args).await;
    let callers = review.split("Callers (1").nth(1).expect("one caller");
    assert!(
        callers.contains("src/board.test.ts:4 (top-level)"),
        "{review}"
    );

    // ── what is dead, what no test runs ──────────────────────────────────
    let args = json!({"repo_id": repo});
    let (_, dead) = call(&client, "find_dead_code", args).await;
    let dead = &dead.expect("structured")["symbols"];
    let names: Vec<&str> = dead
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["forgotten"]);
    let args = json!({"repo_id": repo, "category": "untested"});
    let (gaps, _) = call(&client, "get_knowledge_gaps", args).await;
    assert!(gaps.contains("format"), "{gaps}");
    assert!(!gaps.contains("Board"), "a test file uses it: {gaps}");
}
