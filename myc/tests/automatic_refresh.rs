//! The index follows the project without `myc analyze` (#184): `myc` commands
//! and the tools of `myc mcp` answer from the files as they are, also in a git
//! worktree that has no index yet, and `myc analyze --watch` follows every
//! save.

use myceliums_storage::RepoRegistry;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Lines, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

/// A git repository whose main checkout is indexed.
struct Repository {
    main: PathBuf,
    data: PathBuf,
    _dir: tempfile::TempDir,
}

const GREET: &str = "export function greet() {\n  return 'hello';\n}\n";

fn caller(name: &str) -> String {
    format!("import {{ greet }} from './greet';\nexport function {name}() {{\n  greet();\n}}\n")
}

impl Repository {
    fn indexed() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repository = Self {
            main: root.join("main"),
            data: root.join("data"),
            _dir: dir,
        };
        std::fs::create_dir_all(&repository.main).unwrap();
        std::fs::write(repository.main.join("greet.ts"), GREET).unwrap();
        repository.git(&repository.main, &["init", "-q", "-b", "main"]);
        repository.commit(&repository.main);
        repository.myc(&repository.main, &["analyze", ".", "--skip-embeddings"]);
        repository
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn commit(&self, dir: &Path) {
        self.git(dir, &["add", "."]);
        self.git(dir, &["commit", "-q", "-m", "work"]);
    }

    /// A new worktree beside the main checkout, on a branch of the same name.
    fn worktree(&self, name: &str) -> PathBuf {
        let path = self.main.with_file_name(name);
        let place = path.to_str().unwrap();
        self.git(&self.main, &["worktree", "add", "-q", "-b", name, place]);
        path
    }

    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_myc"));
        command
            .args(args)
            .current_dir(dir)
            .env("MYCELIUMS_DATA_DIR", &self.data)
            .env("HOME", &self.data)
            .env("RUST_LOG", "error");
        command
    }

    fn myc(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.command(dir, args).output().expect("myc runs");
        assert!(output.status.success(), "myc {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The projects that have an index.
    fn projects(&self) -> Vec<PathBuf> {
        let registry = RepoRegistry::load(&self.data.join("repos.json")).unwrap();
        let mut paths: Vec<PathBuf> = registry.list().iter().map(|r| (&r.path).into()).collect();
        paths.sort();
        paths
    }
}

/// An agent's session with `myc mcp`.
struct Session {
    server: Child,
    input: ChildStdin,
    answers: Lines<BufReader<ChildStdout>>,
    id: u64,
}

impl Session {
    fn in_dir(repository: &Repository, dir: &Path) -> Self {
        Self::with(&mut repository.command(dir, &["mcp"]))
    }

    fn with(command: &mut Command) -> Self {
        let mut server = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("myc mcp runs");
        let mut session = Self {
            input: server.stdin.take().unwrap(),
            answers: BufReader::new(server.stdout.take().unwrap()).lines(),
            server,
            id: 0,
        };
        let client = json!({"name": "automatic_refresh", "version": "1"});
        session.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": client}),
        );
        session.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        session
    }

    fn send(&mut self, message: Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self.answers.next().expect("myc mcp answers").unwrap();
            let answer: Value = serde_json::from_str(&line).unwrap();
            if answer["id"] == id {
                return answer["result"].clone();
            }
        }
    }

    fn callers(&mut self, symbol: &str) -> String {
        let arguments = json!({"symbol_name": symbol});
        let result = self.request(
            "tools/call",
            json!({"name": "find_callers", "arguments": arguments}),
        );
        let text = result["content"][0]["text"].as_str();
        text.unwrap_or_else(|| panic!("no text: {result}"))
            .to_string()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn a_command_answers_from_the_files_as_they_are() {
    let repository = Repository::indexed();
    let main = &repository.main;
    let before = repository.myc(main, &["callers", "greet"]);
    assert!(before.contains("= HEAD, up to date"), "{before}");

    std::fs::write(main.join("welcome.ts"), caller("welcome")).unwrap();
    let after = repository.myc(main, &["callers", "greet"]);
    assert!(after.contains("welcome.ts"), "{after}");
    assert!(after.contains("= HEAD, up to date"), "{after}");

    std::fs::remove_file(main.join("welcome.ts")).unwrap();
    let gone = repository.myc(main, &["callers", "greet"]);
    assert!(!gone.contains("welcome"), "{gone}");
}

/// Two agents, each in a worktree of its own, neither of which has an index.
#[test]
fn an_agent_sees_what_another_committed_once_its_worktree_has_it() {
    let repository = Repository::indexed();
    let (a, b) = (repository.worktree("a"), repository.worktree("b"));
    let mut agent = Session::in_dir(&repository, &b);

    std::fs::write(a.join("welcome.ts"), caller("welcome")).unwrap();
    let in_a = repository.myc(&a, &["callers", "greet"]);
    assert!(in_a.contains("welcome.ts"), "{in_a}");
    let in_b = agent.callers("greet");
    assert!(!in_b.contains("welcome"), "it is not there yet: {in_b}");
    assert!(in_b.contains("= HEAD, up to date."), "{in_b}");
    let all = [&a, &b, &repository.main].map(PathBuf::clone);
    assert_eq!(repository.projects(), all, "an index each");

    repository.commit(&a);
    repository.git(&b, &["merge", "-q", "a"]);
    let in_b = agent.callers("greet");
    assert!(in_b.contains("welcome.ts"), "{in_b}");
    assert!(in_b.contains("= HEAD, up to date."), "{in_b}");
    let in_main = repository.myc(&repository.main, &["callers", "greet"]);
    assert!(!in_main.contains("welcome"), "{in_main}");

    // The index of a worktree that is gone goes when the next one comes.
    let gone = a.to_str().unwrap();
    repository.git(&repository.main, &["worktree", "remove", gone]);
    let c = repository.worktree("c");
    assert!(repository.myc(&c, &["explore", "greet"]).contains("hello"));
    assert_eq!(repository.projects(), [b, c, repository.main.clone()]);
}

/// The analysis runs in a process of its own. If that breaks off, the agent
/// keeps its tools and is told.
#[cfg(unix)]
#[test]
fn a_crash_of_the_analysis_leaves_the_server_running() {
    use std::os::unix::fs::PermissionsExt as _;
    let repository = Repository::indexed();
    let main = &repository.main;
    let crashing = repository.data.join("crashing-myc");
    std::fs::write(&crashing, "#!/bin/sh\nkill -SEGV $$\n").unwrap();
    std::fs::set_permissions(&crashing, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = repository.command(main, &["mcp"]);
    let mut agent = Session::with(command.env("MYC_SESSION_REINDEX_EXE", &crashing));

    std::fs::write(main.join("welcome.ts"), caller("welcome")).unwrap();
    for _ in 0..2 {
        let answer = agent.callers("greet");
        let why = "1 file changed since indexing — the refresh failed (the analysis broke off (";
        assert!(answer.contains(why), "{answer}");
    }
}

#[test]
fn watching_follows_every_save() {
    let repository = Repository::indexed();
    let mut watcher = repository
        .command(
            &repository.main,
            &["analyze", ".", "--skip-embeddings", "--watch"],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("myc runs");
    let output = BufReader::new(watcher.stdout.take().unwrap()).lines();
    let (send, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        output
            .map_while(Result::ok)
            .try_for_each(|line| send.send(line))
    });
    let line_with = |text: &str| loop {
        match lines.recv_timeout(Duration::from_secs(60)) {
            Ok(line) if line.contains(text) => break line,
            Ok(_) => {}
            Err(e) => panic!("no line with {text:?}: {e}"),
        }
    };
    line_with("Watching ");
    for (name, changed) in [("welcome", "welcome.ts"), ("goodbye", "goodbye.ts")] {
        std::fs::write(repository.main.join(changed), caller(name)).unwrap();
        assert!(line_with("1 changed file(s)").contains(changed));
        line_with("Updated in ");
    }
    let _ = watcher.kill();
    let _ = watcher.wait();
    let callers = repository.myc(&repository.main, &["callers", "greet"]);
    assert!(callers.contains("goodbye.ts"), "{callers}");
}
