//! An answer shows the project as it is when the question comes (#184): an
//! edit, a new file and a deletion are in the index before the tool answers,
//! without `analyze` and without a commit. Where that cannot be, the `Index:`
//! line says so and the previous index answers.
//!
//! `MYCELIUMS_DATA_DIR` is process-wide: the tests share one data directory and
//! have a project each.

use myceliums_mcp::{AnalyzeParams, MyceliumsMcp, SearchCodeParams, SymbolContextParams};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

struct Project {
    path: PathBuf,
    id: String,
    server: MyceliumsMcp,
    _dir: tempfile::TempDir,
}

impl Project {
    /// A project of these files (name, content), analyzed.
    async fn with(files: &[(&str, &str)]) -> Self {
        static DATA: OnceLock<tempfile::TempDir> = OnceLock::new();
        DATA.get_or_init(|| {
            let data = tempfile::tempdir().unwrap();
            std::env::set_var("MYCELIUMS_DATA_DIR", data.path());
            data
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let project = Self {
            id: myceliums_core::analyzer::repo_id_from_path(&path),
            path,
            server: MyceliumsMcp::new(),
            _dir: dir,
        };
        for (name, content) in files {
            project.write(name, content);
        }
        let params = AnalyzeParams {
            path: project.path.to_string_lossy().into_owned(),
            skip_embeddings: Some(true),
            ..Default::default()
        };
        project.server.analyze_for_test(params).await.unwrap();
        project
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.path.join(name), content).unwrap();
    }

    /// `explain_symbol`'s older twin: source, callers and callees.
    async fn explain(&self, symbol: &str) -> Result<String, String> {
        let params = SymbolContextParams {
            repo_id: self.id.clone(),
            symbol_name: symbol.to_string(),
        };
        self.server.symbol_context_for_test(params).await
    }

    async fn search(&self, query: &str) -> String {
        let params = SearchCodeParams {
            repo_id: Some(self.id.clone()),
            query: query.to_string(),
            ..Default::default()
        };
        self.server.search_code_for_test(params).await.unwrap()
    }
}

fn index_line(answer: &str) -> &str {
    answer.lines().next().unwrap_or_default()
}

const GREET: &str = "export function greet() {\n  return 'hello';\n}\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_shows_the_files_as_they_are() {
    let project = Project::with(&[("greet.ts", GREET)]).await;
    let first = project.explain("greet").await.unwrap();
    assert!(first.contains("'hello'"), "{first}");

    // Edited, a new file, and several questions at once.
    project.write("greet.ts", &GREET.replace("hello", "good morning"));
    let caller = "import { greet } from './greet';\nexport function welcome() {\n  greet();\n}\n";
    project.write("welcome.ts", caller);
    let (source, found, new) = tokio::join!(
        project.explain("greet"),
        project.search("welcome"),
        project.explain("welcome")
    );
    let source = source.unwrap();
    assert!(source.contains("'good morning'"), "{source}");
    assert!(source.contains("welcome"), "its new caller: {source}");
    assert!(found.contains("welcome.ts"), "{found}");
    for answer in [&source, &found, &new.unwrap()] {
        let line = index_line(answer);
        assert!(
            line.starts_with(&format!("Index: {}", project.id)),
            "{line}"
        );
        assert!(line.ends_with(", up to date."), "{line}");
    }

    std::fs::remove_file(project.path.join("welcome.ts")).unwrap();
    let gone = project.explain("welcome").await.unwrap_err();
    assert!(gone.contains("not found in the index"), "{gone}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_project_can_ask_for_a_refresh_only_by_analyze() {
    let config = "[analysis]\nauto_refresh = false\n";
    let project = Project::with(&[(".myceliums.toml", config), ("greet.ts", GREET)]).await;
    project.write("greet.ts", &GREET.replace("hello", "good morning"));
    let before = project.explain("greet").await.unwrap();
    assert!(before.contains("'hello'"), "{before}");
    let line = index_line(&before);
    assert!(
        line.ends_with("but 1 file changed since indexing — run analyze to refresh."),
        "{line}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_a_refresh_fails_the_previous_index_answers_and_the_reason_is_named() {
    let project = Project::with(&[("greet.ts", GREET)]).await;
    project.write(".myceliums.toml", "[analysis\n");
    project.write("greet.ts", &GREET.replace("hello", "good morning"));
    for _ in 0..2 {
        let before = project.explain("greet").await.unwrap();
        assert!(before.contains("'hello'"), "{before}");
        let line = index_line(&before);
        assert!(
            line.contains("but 2 files changed since indexing"),
            "{line}"
        );
        assert!(line.contains("the refresh failed ("), "{line}");
        assert!(line.contains(".myceliums.toml"), "{line}");
        assert!(line.ends_with("), run analyze."), "{line}");
    }
    // Mended, `analyze` brings it up to date at once.
    project.write(".myceliums.toml", "");
    let path: &Path = &project.path;
    let params = AnalyzeParams {
        path: path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    project.server.analyze_for_test(params).await.unwrap();
    let after = project.explain("greet").await.unwrap();
    assert!(after.contains("'good morning'"), "{after}");
}
