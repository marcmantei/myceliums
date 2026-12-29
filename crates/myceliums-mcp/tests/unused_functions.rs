//! `find_dead_code` over a real MCP session (#251): first what nothing in the
//! project can use, then what a decorator or a mention may use, and no tests
//! unless asked for.
//!
//! This binary owns its data directory, so it may analyze.

use myceliums_mcp::{AnalyzeParams, MyceliumsMcp, Toolsets};
use rmcp::model::CallToolRequestParams;
use rmcp::ServiceExt;
use serde_json::{json, Value};
use std::process::Command;

const APP: &str = r#"from flask import Flask

app = Flask(__name__)


@app.errorhandler(404)
def not_found(error):
    return "nothing here"


def nightly():
    return 1


def left_over():
    return 2


class Session:
    def __enter__(self):
        return self
"#;

const JOBS: &str = "jobs:\n  - run: nightly\n";

const TEST: &str = "def test_left_over():\n    assert True\n";

#[tokio::test]
async fn the_surest_come_first_and_tests_are_left_out() {
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("MYCELIUMS_DATA_DIR", data.path());
    std::env::set_var("HOME", data.path());
    let project = tempfile::tempdir().unwrap();
    for (file, text) in [("app.py", APP), ("jobs.yaml", JOBS), ("test_app.py", TEST)] {
        std::fs::write(project.path().join(file), text).unwrap();
    }
    let init = Command::new("git")
        .args(["init", "-q"])
        .arg(project.path())
        .status();
    assert!(init.expect("git runs").success());
    let project = project.path().canonicalize().unwrap();
    MyceliumsMcp::new()
        .analyze_for_test(AnalyzeParams {
            path: project.to_string_lossy().into_owned(),
            skip_embeddings: Some(true),
            ..Default::default()
        })
        .await
        .expect("analyze");

    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = MyceliumsMcp::new()
            .into_router_with_toolsets_for_test(&Toolsets::all())
            .serve(server_io)
            .await
            .expect("server starts");
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.expect("client connects");
    let find = async |mut args: Value| -> Value {
        args["repo_id"] = json!(myceliums_core::analyzer::repo_id_from_path(&project));
        let request = CallToolRequestParams::new("find_dead_code")
            .with_arguments(args.as_object().unwrap().clone());
        let result = client.call_tool(request).await.expect("no protocol error");
        result.structured_content.expect("a structured answer")
    };

    let found = find(json!({})).await;
    let functions: Vec<_> = found["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (&s["name"], &s["mentions"], &s["decorators"]))
        .collect();
    assert_eq!(
        functions,
        [
            (&json!("left_over"), &json!(0), &Value::Null),
            (
                &json!("not_found"),
                &json!(0),
                &json!(["@app.errorhandler(404)"])
            ),
            (&json!("nightly"), &json!(1), &Value::Null),
        ],
        "{found}"
    );
    assert_eq!(found["tests_left_out"], 1);
    assert_eq!(found["total_count"], 3);
    // A client may check an answer against the tool's schema.
    let tools = MyceliumsMcp::tool_list_for_test(&Toolsets::default());
    let tool = tools.iter().find(|t| t.name == "find_dead_code").unwrap();
    let schema = json!(tool.output_schema);
    let required = &schema["$defs"]["DeadCodeItem"]["required"];
    for field in required.as_array().expect("a list of fields") {
        let field = field.as_str().unwrap();
        let missing = |item: &&Value| item.get(field).is_none();
        let items = found["symbols"].as_array().unwrap();
        assert_eq!(items.iter().find(missing), None, "no {field}");
    }

    let found = find(json!({"include_tests": true})).await;
    assert_eq!(found["tests_left_out"], 0);
    assert_eq!(found["total_count"], 4);

    // #273: every name contains the empty text after a last comma.
    for (patterns, count) in [("", 3), ("left_,", 2), (" , nightly", 2), ("left_,n", 0)] {
        let found = find(json!({"exclude_patterns": patterns})).await;
        assert_eq!(found["total_count"], count, "{patterns:?}");
    }
}
