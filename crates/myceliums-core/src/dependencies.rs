//! Which files use which others, and how tightly the parts of a project hang
//! together.
//!
//! A file uses another when its code, inside its definitions or outside them,
//! calls, uses or imports something that the other defines.

use crate::navigation::lead_of;
use crate::resolver::is_ambiguous_call;
use myceliums_storage::{CodeSymbol, Relationship, RelationshipKind};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};

/// File-level dependency entry; every list is in the order of the paths.
#[derive(Debug, Clone)]
pub struct FileDependency {
    /// Repository-relative file path.
    pub file_path: String,
    /// Files this file uses directly.
    pub direct_deps: Vec<String>,
    /// Files this file uses directly or through other files.
    pub transitive_deps: Vec<String>,
    /// Files that use this file directly.
    pub dependents: Vec<String>,
    /// Files in none of the other lists that this one may use or that may use
    /// it: only calls that several symbols qualify for join them.
    pub uncertain: Vec<String>,
}

/// Module-level coupling metrics (Robert Martin's Ca/Ce/I).
#[derive(Debug, Clone)]
pub struct ModuleCoupling {
    /// The module (file or directory) the metrics are for.
    pub module_path: String,
    /// Afferent coupling: number of other modules that depend on this one
    pub afferent: u32,
    /// Efferent coupling: number of other modules this one depends on
    pub efferent: u32,
    /// Instability: Ce / (Ca + Ce), range [0,1]. 1 = maximally unstable
    pub instability: f64,
}

/// Which files use which others: every `(user, used)` once. A call that
/// several symbols qualify for ([`is_ambiguous_call`]) counts only if they are
/// overloads in one file. Otherwise a file would use every other one that has
/// a method of the same name.
pub(crate) fn file_uses<'a>(
    symbols: &'a [CodeSymbol],
    relationships: impl IntoIterator<Item = &'a Relationship>,
) -> HashSet<(Cow<'a, str>, &'a str)> {
    let targets: HashMap<&str, (&str, &str)> = symbols
        .iter()
        .map(|s| (s.uid.as_str(), (s.name.as_str(), s.file_path.as_str())))
        .collect();
    let edges: Vec<&Relationship> = relationships.into_iter().collect();
    // The edges of one call have the same source, line and name.
    let call_and_file = |edge: &'a Relationship| {
        let (name, file) = *targets.get(edge.target_uid.as_str())?;
        Some((
            (edge.source_uid.as_str(), edge.metadata.as_str(), name),
            file,
        ))
    };
    let mut candidate_files: HashMap<_, Vec<&str>> = HashMap::new();
    let guesses = edges.iter().filter(|edge| is_ambiguous_call(edge));
    for (call, file) in guesses.filter_map(|edge| call_and_file(edge)) {
        candidate_files.entry(call).or_default().push(file);
    }
    let leads_to_one_file = |edge: &'a Relationship| {
        let call = call_and_file(edge).map(|(call, _)| call);
        let files = call.and_then(|call| candidate_files.get(&call));
        files.is_some_and(|files| files.len() > 1 && files.iter().all(|f| *f == files[0]))
    };
    let certain = edges
        .iter()
        .copied()
        .filter(|edge| !is_ambiguous_call(edge) || leads_to_one_file(edge));
    joined_files(symbols, certain)
}

/// The files at both ends of every call, use and import, unless it is one file.
fn joined_files<'a>(
    symbols: &'a [CodeSymbol],
    relationships: impl IntoIterator<Item = &'a Relationship>,
) -> HashSet<(Cow<'a, str>, &'a str)> {
    use RelationshipKind::{Calls, Imports, LeadsTo};
    let file_of: HashMap<&str, &str> = symbols
        .iter()
        .map(|symbol| (symbol.uid.as_str(), symbol.file_path.as_str()))
        .collect();
    relationships
        .into_iter()
        .filter(|edge| matches!(edge.kind, Calls | LeadsTo | Imports))
        .filter_map(|edge| {
            let used = *file_of.get(edge.target_uid.as_str())?;
            let user = match file_of.get(edge.source_uid.as_str()) {
                Some(file) => Cow::Borrowed(*file),
                // Code outside every definition: the edge names its file.
                None => Cow::Owned(lead_of(edge)?.file?),
            };
            (user != used).then_some((user, used))
        })
        .collect()
}

/// The files that `file_path` uses, directly and through others up to
/// `max_depth` steps away, and the files that use it.
pub fn compute_file_dependencies(
    symbols: &[CodeSymbol],
    relationships: &[Relationship],
    file_path: &str,
    max_depth: Option<u32>,
) -> FileDependency {
    let uses = file_uses(symbols, relationships);
    let mut used_by: HashMap<&str, Vec<&str>> = HashMap::new();
    for (user, used) in &uses {
        used_by.entry(user).or_default().push(used);
    }

    let mut transitive: HashSet<&str> = HashSet::new();
    let mut queue = VecDeque::from([(file_path, 0)]);
    while let Some((file, steps)) = queue.pop_front() {
        if max_depth.is_some_and(|most| steps >= most) {
            break;
        }
        for &used in used_by.get(file).into_iter().flatten() {
            if used != file_path && transitive.insert(used) {
                queue.push_back((used, steps + 1));
            }
        }
    }

    let users = uses.iter().filter(|(_, used)| *used == file_path);
    let users: HashSet<&str> = users.map(|(user, _)| user.as_ref()).collect();
    let direct = used_by.get(file_path).into_iter().flatten();
    let guesses = relationships.iter().filter(|edge| is_ambiguous_call(edge));
    let guesses = joined_files(symbols, guesses);
    let uncertain: HashSet<&str> = guesses
        .iter()
        .filter_map(|(user, used)| match user.as_ref() {
            user if user == file_path => Some(*used),
            user if *used == file_path => Some(user),
            _ => None,
        })
        .filter(|file| !transitive.contains(file) && !users.contains(file))
        .collect();
    FileDependency {
        file_path: file_path.to_string(),
        direct_deps: in_order(direct.copied()),
        dependents: in_order(users.iter().copied()),
        uncertain: in_order(uncertain),
        transitive_deps: in_order(transitive),
    }
}

fn in_order<'a>(files: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut files: Vec<String> = files.into_iter().map(str::to_string).collect();
    files.sort_unstable();
    files
}

/// Coupling metrics of every file, or of every directory, that uses another
/// or is used by one. The most unstable that others depend on come first; what
/// nothing depends on breaks nothing, however unstable, and comes last.
pub fn compute_module_coupling<'a>(
    symbols: &'a [CodeSymbol],
    relationships: impl IntoIterator<Item = &'a Relationship>,
    group_by_directory: bool,
) -> Vec<ModuleCoupling> {
    let uses = file_uses(symbols, relationships);
    let files = uses.iter().map(|(user, used)| (user.as_ref(), *used));
    let links: HashSet<(&str, &str)> = if group_by_directory {
        files
            .map(|(user, used)| (directory_of(user), directory_of(used)))
            .filter(|(user, used)| user != used)
            .collect()
    } else {
        files.collect()
    };

    let mut coupling: HashMap<&str, (u32, u32)> = HashMap::new();
    for (user, used) in links {
        coupling.entry(used).or_default().0 += 1;
        coupling.entry(user).or_default().1 += 1;
    }
    let mut modules: Vec<ModuleCoupling> = coupling
        .into_iter()
        .map(|(module, (afferent, efferent))| ModuleCoupling {
            module_path: module.to_string(),
            afferent,
            efferent,
            instability: f64::from(efferent) / f64::from(afferent + efferent),
        })
        .collect();
    modules.sort_unstable_by(|a, b| {
        let used_first = (a.afferent == 0).cmp(&(b.afferent == 0));
        used_first
            .then_with(|| b.instability.total_cmp(&a.instability))
            .then_with(|| a.module_path.cmp(&b.module_path))
    });
    modules
}

fn directory_of(path: &str) -> &str {
    path.rfind('/').map_or(".", |end| &path[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_storage::SymbolKind;

    fn make_symbol(uid: &str, name: &str, file: &str) -> CodeSymbol {
        CodeSymbol {
            uid: uid.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: SymbolKind::Function,
            file_path: file.to_string(),
            start_line: 1,
            end_line: 10,
            signature: String::new(),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: None,
        }
    }

    fn make_import(source: &str, target: &str) -> Relationship {
        Relationship {
            uid: format!("{}->{}", source, target),
            source_uid: source.to_string(),
            target_uid: target.to_string(),
            kind: RelationshipKind::Imports,
            repo_id: "test".to_string(),
            metadata: String::new(),
        }
    }

    #[test]
    fn calls_uses_and_imports_make_a_file_use_another() {
        use RelationshipKind::{Calls, ContainedBy, Imports, LeadsTo, Mentions};
        let symbols = [
            make_symbol("a", "a", "src/a.rs"),
            make_symbol("b", "b", "src/b.rs"),
        ];
        let used_by_a = |kind: RelationshipKind| {
            let edge = Relationship {
                kind,
                ..make_import("a", "b")
            };
            compute_file_dependencies(&symbols, &[edge], "src/a.rs", None).direct_deps
        };
        for kind in [Calls, LeadsTo, Imports] {
            assert_eq!(used_by_a(kind.clone()), ["src/b.rs"], "{kind}");
        }
        for kind in [ContainedBy, Mentions] {
            assert!(used_by_a(kind.clone()).is_empty(), "{kind}");
        }
    }

    /// #273: `self.cache.fetch()` made a file use every other with a `fetch`.
    #[test]
    fn a_call_with_several_candidates_makes_no_file_use_another() {
        let symbols = ["a", "b", "c"].map(|name| make_symbol(name, name, name));
        let call = |source: &str, target: &str, resolution: &str| Relationship {
            kind: RelationshipKind::Calls,
            metadata: format!("line:1;resolved:{resolution}"),
            ..make_import(source, target)
        };
        let edges = [
            call("a", "b", "ambiguous"),
            call("a", "c", "ambiguous"),
            call("a", "c", "name-match"),
        ];
        let of_a = compute_file_dependencies(&symbols, &edges, "a", None);
        assert_eq!(of_a.direct_deps, ["c"]);
        // But the answer must not read as "nothing uses b" either.
        assert_eq!(of_a.uncertain, ["b"]);
        let of_b = compute_file_dependencies(&symbols, &edges, "b", None);
        assert!(of_b.dependents.is_empty());
        assert_eq!(of_b.uncertain, ["a"]);
        let of_c = compute_file_dependencies(&symbols, &edges, "c", None);
        assert!(of_c.uncertain.is_empty());

        let modules = compute_module_coupling(&symbols, &edges, false);
        let names: Vec<&str> = modules.iter().map(|m| m.module_path.as_str()).collect();
        assert_eq!(names, ["c", "a"]);
    }

    /// Which of two overloads a call means is not known, but in which file.
    #[test]
    fn a_call_of_overloads_uses_their_file() {
        let place = |uid: &str, file: &str| make_symbol(uid, "format", file);
        let symbols = [
            make_symbol("user", "print", "User.java"),
            place("1", "Text.java"),
            place("2", "Text.java"),
            place("3", "Date.java"),
        ];
        let call = |line: u32, target: &str| Relationship {
            kind: RelationshipKind::Calls,
            metadata: format!("line:{line};resolved:ambiguous"),
            ..make_import("user", target)
        };
        let used = |edges: &[Relationship]| {
            compute_file_dependencies(&symbols, edges, "User.java", None).direct_deps
        };
        assert_eq!(used(&[call(5, "1"), call(5, "2")]), ["Text.java"]);
        assert!(used(&[call(5, "1"), call(5, "3")]).is_empty());
        // Two calls on different lines, whose other candidates have no edge.
        assert!(used(&[call(5, "1"), call(6, "2")]).is_empty());
    }

    #[test]
    fn code_outside_every_definition_uses_files_too() {
        let symbols = [make_symbol("b", "b", "src/b.py")];
        let edges = [Relationship {
            kind: RelationshipKind::LeadsTo,
            metadata: r#"{"how":"top-level","line":3,"file":"run.py"}"#.to_string(),
            ..make_import("the uid of run.py", "b")
        }];
        let of = |file| compute_file_dependencies(&symbols, &edges, file, None);
        assert_eq!(of("run.py").direct_deps, ["src/b.py"]);
        assert_eq!(of("src/b.py").dependents, ["run.py"]);

        let modules = compute_module_coupling(&symbols, &edges, false);
        let links: Vec<(&str, u32, u32)> = modules
            .iter()
            .map(|m| (m.module_path.as_str(), m.afferent, m.efferent))
            .collect();
        assert_eq!(links, [("src/b.py", 1, 0), ("run.py", 0, 1)]);
    }

    #[test]
    fn the_most_unstable_that_others_depend_on_come_first() {
        let symbols = ["main", "a", "b", "base"].map(|name| make_symbol(name, name, name));
        let edges = [
            ("main", "a"),
            ("main", "b"),
            ("a", "b"),
            ("a", "base"),
            ("b", "base"),
        ]
        .map(|(user, used)| make_import(user, used));
        let modules = compute_module_coupling(&symbols, &edges, false);
        let names: Vec<&str> = modules.iter().map(|m| m.module_path.as_str()).collect();
        assert_eq!(names, ["a", "b", "base", "main"]);
    }

    #[test]
    fn test_direct_dependencies() {
        let symbols = vec![
            make_symbol("a", "func_a", "src/a.rs"),
            make_symbol("b", "func_b", "src/b.rs"),
            make_symbol("c", "func_c", "src/c.rs"),
        ];
        // a imports b, b imports c
        let rels = vec![make_import("a", "b"), make_import("b", "c")];

        let dep = compute_file_dependencies(&symbols, &rels, "src/a.rs", None);
        assert_eq!(dep.direct_deps, vec!["src/b.rs"]);
        assert!(dep.transitive_deps.contains(&"src/b.rs".to_string()));
        assert!(dep.transitive_deps.contains(&"src/c.rs".to_string()));
    }

    #[test]
    fn test_dependents() {
        let symbols = vec![
            make_symbol("a", "func_a", "src/a.rs"),
            make_symbol("b", "func_b", "src/b.rs"),
        ];
        let rels = vec![make_import("a", "b")];

        let dep = compute_file_dependencies(&symbols, &rels, "src/b.rs", None);
        assert!(dep.dependents.contains(&"src/a.rs".to_string()));
    }

    #[test]
    fn test_module_coupling() {
        let symbols = vec![
            make_symbol("a", "func_a", "src/auth/login.rs"),
            make_symbol("b", "func_b", "src/db/query.rs"),
            make_symbol("c", "func_c", "src/api/handler.rs"),
        ];
        // auth imports db, api imports auth
        let rels = vec![make_import("a", "b"), make_import("c", "a")];

        let coupling = compute_module_coupling(&symbols, &rels, true);
        assert!(!coupling.is_empty());

        // src/auth should have Ca=1 (api depends on it), Ce=1 (it depends on db)
        let auth = coupling.iter().find(|c| c.module_path == "src/auth");
        assert!(auth.is_some());
        let auth = auth.unwrap();
        assert_eq!(auth.afferent, 1);
        assert_eq!(auth.efferent, 1);
        assert!((auth.instability - 0.5).abs() < 0.01);
    }

    #[test]
    fn test_transitive_depth_limit() {
        let symbols = vec![
            make_symbol("a", "func_a", "src/a.rs"),
            make_symbol("b", "func_b", "src/b.rs"),
            make_symbol("c", "func_c", "src/c.rs"),
            make_symbol("d", "func_d", "src/d.rs"),
        ];
        // a → b → c → d
        let rels = vec![
            make_import("a", "b"),
            make_import("b", "c"),
            make_import("c", "d"),
        ];

        // max_depth=2: should include b and c but NOT d
        let dep = compute_file_dependencies(&symbols, &rels, "src/a.rs", Some(2));
        assert!(dep.transitive_deps.contains(&"src/b.rs".to_string()));
        assert!(dep.transitive_deps.contains(&"src/c.rs".to_string()));
        assert!(
            !dep.transitive_deps.contains(&"src/d.rs".to_string()),
            "d should be excluded at depth 3"
        );
    }

    #[test]
    fn test_circular_import_handling() {
        let symbols = vec![
            make_symbol("a", "func_a", "src/a.rs"),
            make_symbol("b", "func_b", "src/b.rs"),
        ];
        // Circular: a → b → a
        let rels = vec![make_import("a", "b"), make_import("b", "a")];

        // Should not infinite loop
        let dep = compute_file_dependencies(&symbols, &rels, "src/a.rs", None);
        assert!(dep.transitive_deps.contains(&"src/b.rs".to_string()));
        // Should also find dependents
        assert!(dep.dependents.contains(&"src/b.rs".to_string()));
    }

    #[test]
    fn test_module_coupling_isolated_files() {
        let symbols = vec![
            make_symbol("a", "func_a", "src/a.rs"),
            make_symbol("b", "func_b", "src/b.rs"),
        ];
        // No import relationships
        let rels: Vec<Relationship> = vec![];

        let coupling = compute_module_coupling(&symbols, &rels, false);
        assert!(
            coupling.is_empty(),
            "Isolated files should produce no coupling entries"
        );
    }

    #[test]
    fn test_file_not_found() {
        let symbols = vec![make_symbol("a", "func_a", "src/a.rs")];
        let rels: Vec<Relationship> = vec![];

        let dep = compute_file_dependencies(&symbols, &rels, "src/nonexistent.rs", None);
        assert!(dep.direct_deps.is_empty());
        assert!(dep.transitive_deps.is_empty());
        assert!(dep.dependents.is_empty());
    }

    #[test]
    fn test_module_coupling_directory_grouping() {
        let symbols = vec![
            make_symbol("a1", "func_a1", "src/auth/login.rs"),
            make_symbol("a2", "func_a2", "src/auth/register.rs"),
            make_symbol("b1", "func_b1", "src/db/query.rs"),
        ];
        // Both auth files import from db
        let rels = vec![make_import("a1", "b1"), make_import("a2", "b1")];

        // Group by directory: src/auth should have Ce=1 (depends on src/db)
        let coupling = compute_module_coupling(&symbols, &rels, true);
        let auth = coupling.iter().find(|c| c.module_path == "src/auth");
        assert!(auth.is_some(), "src/auth should appear in coupling");
        let auth = auth.unwrap();
        // Two import edges but same directory pair → Ce=1
        assert_eq!(auth.efferent, 1);
    }
}
