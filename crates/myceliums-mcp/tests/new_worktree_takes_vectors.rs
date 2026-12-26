//! The first index of a new git worktree takes the vectors of the main
//! checkout's index for every symbol whose text is the same (#184), and only
//! the others are left to the model.
//!
//! No model is downloaded: the vectors of the main index are written by the
//! test, under an `openai-compatible` model whose endpoint nothing listens on.
//!
//! This binary owns its data directory (`MYCELIUMS_DATA_DIR` is
//! process-wide), so it has one test.

use myceliums_core::config::CONFIG_FILENAME;
use myceliums_core::IndexEmbeddingMeta;
use myceliums_mcp::{AnalyzeParams, MyceliumsMcp};
use myceliums_storage::{RepoRegistry, Store};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let done = Command::new("git")
        .args(identity)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {done:?}");
}

/// Analyzes the project at `path` without running a model.
async fn analyze(server: &MyceliumsMcp, path: &Path) -> String {
    let params = AnalyzeParams {
        path: path.to_string_lossy().into_owned(),
        skip_embeddings: Some(true),
        ..Default::default()
    };
    server.analyze_for_test(params).await.expect("analyze")
}

/// The index of the project at `path`.
async fn index(data: &Path, path: &Path) -> Store {
    let id = myceliums_core::analyzer::repo_id_from_path(&path.canonicalize().unwrap());
    Store::open_existing(&RepoRegistry::repo_db_path(data, &id), &id)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_new_worktree_takes_the_vectors_of_the_main_checkout() {
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("MYCELIUMS_DATA_DIR", data.path());
    std::env::set_var("HOME", data.path());
    let server = MyceliumsMcp::new();

    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    std::fs::create_dir_all(main.join("src")).unwrap();
    let function = |name: &str, value: u32| {
        format!("export function {name}(): number {{\n    return {value};\n}}\n")
    };
    std::fs::write(main.join("src/a.ts"), function("alpha", 1)).unwrap();
    std::fs::write(main.join("src/b.ts"), function("beta", 2)).unwrap();
    // Nothing listens on the discard port.
    let config = format!(
        "[embedding]\nprovider = \"openai-compatible\"\nmodel = \"unreachable\"\n\
         base_url = \"http://127.0.0.1:9/v1\"\ndim = {}\n",
        myceliums_storage::schema::DEFAULT_EMBEDDING_DIM
    );
    std::fs::write(main.join(CONFIG_FILENAME), config).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "first"]);

    // The main index, with a vector per symbol as a run with the model would
    // have left it.
    analyze(&server, &main).await;
    let store = index(data.path(), &main).await;
    let embedding = myceliums_core::ProjectConfig::load(&main.join(CONFIG_FILENAME))
        .unwrap()
        .embedding;
    let meta = IndexEmbeddingMeta::from_config(&embedding).unwrap();
    let symbols = store.get_symbols().await.unwrap();
    let vector = |at: usize| -> Vec<f32> { (0..meta.dim).map(|i| f32::from(i == at)).collect() };
    let vectors = symbols.iter().enumerate();
    let vectors = vectors.map(|(at, symbol)| (symbol.uid.clone(), vector(at)));
    store.store_embeddings(vectors.collect()).await.unwrap();
    let recorded = serde_json::to_string(&meta).unwrap();
    store
        .set_index_meta(IndexEmbeddingMeta::META_KEY, &recorded)
        .await
        .unwrap();
    let vectors_of = |store: Store| async move {
        let symbols = store.get_symbols_with_vectors().await.unwrap();
        let by_name = symbols.into_iter().map(|(s, v)| (s.qualified_name, v));
        by_name.collect::<HashMap<_, _>>()
    };
    let of_main = vectors_of(store).await;
    assert!(of_main["alpha"].is_some() && of_main["beta"].is_some());

    // A worktree in the checkout, in which one function changes.
    git(&main, &["worktree", "add", "-q", "feature"]);
    let feature = main.join("feature");
    std::fs::write(feature.join("src/b.ts"), function("beta", 3)).unwrap();
    let answer = analyze(&server, &feature).await;
    let of_feature = vectors_of(index(data.path(), &feature).await).await;
    assert_eq!(of_feature["alpha"], of_main["alpha"]);
    assert_eq!(of_feature["beta"], None, "its text changed");
    let (taken, total) = (
        of_feature.values().flatten().count(),
        of_feature.values().count(),
    );
    let expected =
        format!("Embeddings:  {taken}/{total} symbols ({taken} taken from other checkouts)");
    assert!(answer.contains(&expected), "{expected}\n{answer}");

    // The worktree is no part of the main checkout's index.
    std::fs::write(main.join("src/a.ts"), function("alpha", 4)).unwrap();
    analyze(&server, &main).await;
    let files = index(data.path(), &main).await.get_files().await.unwrap();
    let mut paths: Vec<_> = files.into_iter().map(|file| file.path).collect();
    paths.sort();
    assert_eq!(paths, ["src/a.ts", "src/b.ts"]);
}
