//! The module tree of the repository's Rust crates, and what a path names in
//! it (#238, #262).
//!
//! | In the code | In the tree |
//! |---|---|
//! | a file that Cargo starts a crate with ([`super::RustCrates`]) | a root |
//! | `mod index;` in `store.rs` | the file `store/index.rs` or `store/index/mod.rs`, below `store` |
//! | `mod tests { … }` | a module in the same file |
//! | `use`, `pub use`, `use prelude::*` | names of the module it is written in |
//!
//! What the `use` declarations lead to is worked out once, for all files
//! together. Each round follows them with what the round before found, until
//! one finds nothing new. So they may lead through each other, in circles
//! too, and it does not matter which one is asked first.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use myceliums_storage::{CodeSymbol, SymbolKind, SymbolMetadata, Visibility};

use super::imports::{closest, is_wildcard, join_relative, stem, Bound};
use super::types::{type_name, Ty, MAX_ALTERNATIVES};
use super::{language_family, parent_dir, CallResolver, Def, DefId, Site};
use crate::parser::{BindingValue, FILE_SCOPE};

/// A module, by its place in [`RustModules::modules`].
pub(super) type ModuleId = usize;

/// How many `use` declarations, one leading through the other, are followed.
const MAX_ROUNDS: usize = 16;

/// How often they are followed again for alternatives that were found later.
const MAX_ROUNDS_AGAIN: usize = 4;

/// How many modules a name is searched in through glob imports.
const MAX_GLOB_REACH: usize = 1024;

/// How many modules lie around another one at most.
const MAX_NESTING: usize = 256;

/// Rust keeps types, values and macros apart: a module and a function may
/// both be called `parse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Namespace {
    /// Modules, crates, structs, enums, traits.
    Type,
    /// Functions, constants, statics, and structs as their own constructors.
    Value,
    Macro,
}

const NAMESPACES: [Namespace; 3] = [Namespace::Type, Namespace::Value, Namespace::Macro];

/// What a name means in each namespace.
type Meaning = [Option<Bound>; 3];

/// What only Rust says of an item.
#[derive(Default)]
pub(super) struct RustItem {
    /// Code outside of its module sees it.
    is_public: bool,
    /// It is there only on a condition: `#[cfg(windows)]`.
    is_conditional: bool,
    /// `macro_rules! check { … }`.
    is_macro: bool,
    /// `#[macro_export]`: the macro is at the root of its crate.
    is_exported: bool,
    /// `mod tests { … }`, not `mod store;`.
    is_inline_module: bool,
    /// The files that `#[path = "unix.rs"]` or `#[cfg_attr(unix, path = "…")]`
    /// give a module.
    paths: Vec<String>,
    /// Without its `#[cfg_attr(…)]` it has the file of its name.
    has_usual_path: bool,
    /// The type that a `type` is another name of.
    pub(super) aliased: Option<String>,
}

impl RustItem {
    pub(super) fn of(symbol: &CodeSymbol, metadata: &SymbolMetadata) -> Self {
        let attributes = metadata.decorators.iter().map(|attribute| {
            let attribute = attribute.trim_start_matches("#[").trim_end_matches(']');
            attribute.trim()
        });
        let path = |attribute: &str| {
            let value = attribute.trim().strip_prefix("path")?.trim_start();
            Some(
                value
                    .strip_prefix('=')?
                    .trim()
                    .trim_matches('"')
                    .to_string(),
            )
        };
        let paths: Vec<String> = attributes.clone().filter_map(path).collect();
        let has_usual_path = paths.is_empty();
        let on_condition = attributes.clone().filter_map(|attribute| {
            let arguments = attribute.strip_prefix("cfg_attr")?.trim_start();
            let arguments = arguments.strip_prefix('(')?.strip_suffix(')')?;
            arguments.split(',').find_map(path)
        });
        let paths = match has_usual_path {
            true => on_condition.collect(),
            false => paths,
        };
        let content = symbol.content.trim();
        let is_alias = symbol.kind == SymbolKind::TypeAlias;
        let aliased = content.split_once('=').filter(|_| is_alias);
        let visibility = metadata.visibility.as_ref();
        Self {
            is_public: visibility.is_some_and(|v| *v != Visibility::Private),
            is_conditional: attributes
                .clone()
                .any(|a| a.starts_with("cfg(") && a != "cfg(test)"),
            is_macro: content.starts_with("macro_rules!"),
            is_exported: attributes.clone().any(|a| a.starts_with("macro_export")),
            is_inline_module: symbol.kind == SymbolKind::Module && !content.ends_with(';'),
            paths,
            has_usual_path,
            aliased: aliased.map(|(_, ty)| ty.trim_end_matches(';').trim().to_string()),
        }
    }
}

/// The module tree of all crates of a repository.
#[derive(Default)]
pub(super) struct RustModules {
    modules: Vec<Module>,
    /// File → its modules by their first line: the file's own, then the ones
    /// inline.
    in_file: HashMap<String, Vec<ModuleId>>,
    uses: Vec<Use>,
    /// The names that some module declares or imports, and those of variants:
    /// no glob import brings another.
    known: HashSet<String>,
    /// Root of a crate → macro → its definitions in the crate.
    macros: HashMap<ModuleId, HashMap<String, Vec<DefId>>>,
    /// File → name → the items that are inside of a function.
    in_functions: HashMap<String, HashMap<String, Vec<DefId>>>,
}

#[derive(Default)]
struct Module {
    name: String,
    file: String,
    /// The lines of an inline module, else [`FILE_SCOPE`].
    lines: (u32, u32),
    is_public: bool,
    /// A file that a `#[path]` names: its modules are next to it, like those of
    /// a `mod.rs`.
    is_named_by_path: bool,
    /// The directory that `#[path = "platform"] mod sys { … }` gives the
    /// modules in it.
    dir: Option<String>,
    /// The modules that declare it: several where `lib.rs` and `main.rs` have
    /// the same `mod store;`, none for the root of a crate.
    outer: Vec<ModuleId>,
    /// The roots of the crates it is part of; none for a part of a repository
    /// that lacks them.
    roots: Vec<ModuleId>,
    names: HashMap<String, Names>,
    /// Its glob imports.
    globs: Vec<usize>,
    /// What an `extern crate` or a `use ::store_core` names.
    crates: Vec<usize>,
}

/// What a module declares and imports under one name.
#[derive(Default)]
struct Names {
    defs: Vec<DefId>,
    modules: Vec<ModuleId>,
    /// `mod store;` without its file in the index: a name of the project that
    /// shows nothing.
    is_unseen_module: bool,
    /// Constants and statics, as bindings of the file.
    values: Vec<usize>,
    uses: Vec<usize>,
}

/// A name or a `*` of a `use` declaration.
struct Use {
    module: ModuleId,
    /// The lines of its module, or of the block it is in.
    lines: (u32, u32),
    path: Vec<String>,
    is_public: bool,
    means: Meaning,
}

impl Use {
    /// What it brings into `namespace`; unknown while it leads to nothing in
    /// any of them, because it binds the name all the same.
    fn meaning(&self, namespace: Namespace) -> Option<Bound> {
        let leads_nowhere = self.means.iter().all(Option::is_none);
        let meaning = self.means[namespace as usize].clone();
        meaning.or_else(|| leads_nowhere.then_some(Bound::Unknown))
    }
}

/// Where a path is written.
#[derive(Clone, Copy)]
struct Place {
    module: ModuleId,
    line: u32,
}

/// How a path is followed.
#[derive(Clone, Copy)]
struct Search {
    /// Where its first name is looked up.
    start: Place,
    /// The module of the code that has it, which has to see what is on the way.
    asking: ModuleId,
    /// The `use` it belongs to: `use log;` does not mean itself.
    of_use: Option<usize>,
    /// A first name that is found nowhere is a library's.
    knows_all: bool,
}

/// A name as other files write it: `r#type` is `type`.
fn plain(name: &str) -> &str {
    let name = name.trim();
    name.strip_prefix("r#").unwrap_or(name)
}

/// The names of a path, `[crate, store, open]` for `crate::store::open`.
pub(super) fn path_names(path: &str) -> Vec<String> {
    let names = path.split("::");
    names.map(|name| plain(name).to_string()).collect()
}

impl RustModules {
    /// The innermost module around `line` of `file`.
    fn at(&self, file: &str, line: u32) -> Option<ModuleId> {
        let modules = self.in_file.get(file)?;
        let before = modules.partition_point(|&m| self.modules[m].lines.0 <= line);
        let mut module = *modules[..before].last()?;
        while self.modules[module].lines.1 < line {
            module = *self.modules[module].outer.first()?;
        }
        Some(module)
    }

    /// Whether `lines` of `file` are those of a module other than the one
    /// around `line`: a constant with that scope is not visible there.
    pub(super) fn is_of_another_module(&self, file: &str, line: u32, lines: (u32, u32)) -> bool {
        let modules = self.in_file.get(file).map_or(&[][..], Vec::as_slice);
        let here = || self.at(file, line).map(|module| self.modules[module].lines);
        modules.len() > 1
            && modules.iter().any(|&m| self.modules[m].lines == lines)
            && here() != Some(lines)
    }

    /// Whether `inner` is `module` or lies in it, and sees what is private there.
    fn is_within(&self, inner: ModuleId, module: ModuleId) -> bool {
        inner == module || self.around(inner).any(|m| m == module)
    }

    /// `module` and the modules around it, the nearest first.
    fn around(&self, module: ModuleId) -> impl Iterator<Item = ModuleId> + '_ {
        let mut seen = HashSet::from([module]);
        let mut open = VecDeque::from([module]);
        std::iter::from_fn(move || {
            let at = open.pop_front()?;
            for &outer in &self.modules[at].outer {
                if seen.len() < MAX_NESTING && seen.insert(outer) {
                    open.push_back(outer);
                }
            }
            Some(at)
        })
    }

    /// The modules around `module` that no other declares.
    fn outermost(&self, module: ModuleId) -> Vec<ModuleId> {
        let is_outermost = |&m: &ModuleId| self.modules[m].outer.is_empty();
        self.around(module).filter(is_outermost).collect()
    }

    fn add(&mut self, module: Module) -> ModuleId {
        self.modules.push(module);
        self.modules.len() - 1
    }

    fn names(&mut self, module: ModuleId, name: &str) -> &mut Names {
        if !self.known.contains(name) {
            self.known.insert(name.to_string());
        }
        let names = &mut self.modules[module].names;
        names.entry(name.to_string()).or_default()
    }
}

impl CallResolver {
    // --- the tree -----------------------------------------------------------

    /// Builds the tree from the definitions and imports of the files.
    pub(super) fn prepare_rust_modules(&mut self) {
        let mut tree = RustModules::default();
        let files: BTreeMap<&str, &[DefId]> = self
            .files
            .keys()
            .map(|file| (file.as_str(), [].as_slice()))
            .chain(self.by_file.iter().map(|(f, ids)| (f.as_str(), &ids[..])))
            .filter(|(file, _)| language_family(file) == Some("rs"))
            .collect();
        for (file, ids) in &files {
            self.add_rust_modules(&mut tree, file, ids);
            self.add_rust_items(&mut tree, file, ids);
        }
        self.link_rust_files(&mut tree, &files);
        for module in 0..tree.modules.len() {
            let mut roots = tree.outermost(module);
            roots.retain(|&root| self.rust_crates.is_root(&tree.modules[root].file));
            tree.modules[module].roots = roots;
        }
        self.collect_rust_macros(&mut tree);
        for file in files.keys() {
            self.add_rust_uses(&mut tree, file);
        }
        self.rust = tree;
        self.follow_rust_uses();
    }

    /// The module of a file and the inline ones in it.
    fn add_rust_modules(&self, tree: &mut RustModules, file: &str, ids: &[DefId]) {
        let mut in_file = vec![tree.add(Module {
            file: file.to_string(),
            lines: FILE_SCOPE,
            ..Module::default()
        })];
        // `ids` come by their first line, an outer definition first.
        let mut around = in_file.clone();
        for def in ids.iter().map(|&id| &self.defs[id]) {
            if !def.rust.is_inline_module || !def.is_top_level() {
                continue;
            }
            let ends_before = |&module: &ModuleId| tree.modules[module].lines.1 < def.end;
            while around.len() > 1 && around.last().is_some_and(ends_before) {
                around.pop();
            }
            let outer = around[around.len() - 1];
            let name = plain(&def.name);
            let module = tree.add(Module {
                name: name.to_string(),
                file: file.to_string(),
                lines: (def.start, def.end),
                is_public: def.rust.is_public,
                dir: def.rust.paths.first().cloned(),
                outer: vec![outer],
                ..Module::default()
            });
            tree.names(outer, name).modules.push(module);
            in_file.push(module);
            around.push(module);
        }
        tree.in_file.insert(file.to_string(), in_file);
    }

    /// What the modules of a file declare.
    fn add_rust_items(&self, tree: &mut RustModules, file: &str, ids: &[DefId]) {
        let functions = ids.iter().map(|&id| &self.defs[id]);
        let functions = functions.filter(|def| def.is_function_like());
        let containers: HashMap<(u32, u32), &Option<String>> = functions
            .map(|def| ((def.start, def.end), &def.container))
            .collect();
        for &id in ids {
            let def = &self.defs[id];
            let name = plain(&def.name);
            if let Some(function) = def.enclosing_fn {
                // What an `impl` in the function has is a member of its type.
                if containers.get(&function) == Some(&&def.container) {
                    let in_functions = tree.in_functions.entry(file.to_string()).or_default();
                    in_functions.entry(name.to_string()).or_default().push(id);
                }
            } else if def.is_top_level() && def.kind != SymbolKind::Module {
                if let Some(module) = tree.at(file, def.start) {
                    tree.names(module, name).defs.push(id);
                }
            }
        }
        let context = self.files.get(file);
        let bindings = context.map_or(&[][..], |context| &context.bindings);
        for (index, binding) in bindings.iter().enumerate() {
            if let (Some(of), BindingValue::Type(ty)) = (&binding.owner, &binding.value) {
                // A variant is declared as one of its enum.
                if of == ty && !tree.known.contains(&binding.name) {
                    tree.known.insert(binding.name.clone());
                }
            }
            let module = tree.at(file, binding.scope.0).filter(|&module| {
                binding.owner.is_none() && tree.modules[module].lines == binding.scope
            });
            if let Some(module) = module {
                let names = tree.names(module, plain(&binding.name));
                names.values.push(index);
            }
        }
    }

    /// Finds the file of every `mod store;`. A file that none declares is the
    /// root of a crate, or its declaration is not visible (in a macro): then
    /// the module it lies below declares it.
    fn link_rust_files(&self, tree: &mut RustModules, files: &BTreeMap<&str, &[DefId]>) {
        let mut declared: Vec<(ModuleId, &Def)> = Vec::new();
        for (file, ids) in files {
            let defs = ids.iter().map(|&id| &self.defs[id]);
            let modules =
                defs.filter(|def| def.kind == SymbolKind::Module && !def.rust.is_inline_module);
            declared.extend(modules.filter_map(|def| Some((tree.at(file, def.start)?, def))));
        }
        // Where the modules of a file are depends on how the file is named.
        for &(outer, def) in declared
            .iter()
            .filter(|(_, def)| !def.rust.paths.is_empty())
        {
            for module in self.rust_files_of(tree, outer, def) {
                tree.modules[module].is_named_by_path =
                    !def.rust.has_usual_path || tree.modules[module].name != plain(&def.name);
            }
        }
        for (outer, def) in declared {
            let name = plain(&def.name);
            let found = self.rust_files_of(tree, outer, def);
            tree.names(outer, name).is_unseen_module |= found.is_empty();
            for module in found {
                tree.names(outer, name).modules.push(module);
                let module = &mut tree.modules[module];
                module.is_public |= def.rust.is_public;
                if !module.outer.contains(&outer) {
                    module.outer.push(outer);
                }
            }
        }
        for &file in files.keys() {
            let module = tree.in_file[file][0];
            if !tree.modules[module].outer.is_empty() || self.rust_crates.is_root(file) {
                continue;
            }
            let place = stem(file).strip_suffix("/mod").unwrap_or(stem(file));
            let name = place.rsplit('/').next().unwrap_or(place);
            let dir = parent_dir(place);
            let around = ["lib.rs", "main.rs", "mod.rs"].map(|name| join_relative(dir, name));
            for outer in around.into_iter().chain([format!("{dir}.rs")]) {
                let outer = tree.in_file.get(&outer).map(|modules| modules[0]);
                if let Some(outer) = outer.filter(|&outer| outer != module) {
                    // Nothing means it where a `mod` has another file.
                    if !tree.names(outer, name).modules.is_empty() {
                        continue;
                    }
                    tree.names(outer, name).modules.push(module);
                    tree.modules[module].outer.push(outer);
                    tree.modules[module].is_public = true;
                }
            }
        }
    }

    /// The modules of the files that the declaration `def` (`mod name;`) in
    /// `outer` means, several where `#[cfg_attr]` decides. It is next to a
    /// crate's root, a `mod.rs` or a file that a `#[path]` names, else in the
    /// directory named like the file of `outer`; in both cases below the inline
    /// modules around it.
    fn rust_files_of(&self, tree: &RustModules, outer: ModuleId, def: &Def) -> Vec<ModuleId> {
        let mut inline: Vec<&Module> = Vec::new();
        let mut around = &tree.modules[outer];
        while around.lines != FILE_SCOPE {
            inline.push(around);
            let Some(&outer) = around.outer.first() else {
                return Vec::new();
            };
            around = &tree.modules[outer];
        }
        let file = around.file.as_str();
        let is_beside = around.is_named_by_path
            || file.rsplit('/').next() == Some("mod.rs")
            || self.rust_crates.is_root(file);
        let mut dir = parent_dir(file).to_string();
        // Named like the file, as long as no other directory comes first.
        let mut own = (!is_beside).then(|| stem(file).to_string());
        for module in inline.into_iter().rev() {
            dir = match &module.dir {
                Some(path) => join_relative(&dir, path),
                None => join_relative(own.as_deref().unwrap_or(&dir), &module.name),
            };
            own = None;
        }
        let name = plain(&def.name);
        let below = own.as_deref().unwrap_or(&dir);
        let usual = [format!("{name}.rs"), format!("{name}/mod.rs")];
        let usual = usual.iter().map(|place| join_relative(below, place));
        let usual = usual.filter_map(|place| tree.in_file.get(&place)).next();
        let named = def.rust.paths.iter().map(|path| join_relative(&dir, path));
        let named = named.filter_map(|place| tree.in_file.get(&place));
        named
            .chain(usual.filter(|_| def.rust.has_usual_path))
            .map(|modules| modules[0])
            .collect()
    }

    /// A macro is visible below and after its definition, with `#[macro_use]`
    /// in all of the crate, and with `#[macro_export]` at the crate's root.
    fn collect_rust_macros(&self, tree: &mut RustModules) {
        let mut found: Vec<(DefId, ModuleId)> = Vec::new();
        for (module, declared) in tree.modules.iter().enumerate() {
            let defs = declared.names.values().flat_map(|names| &names.defs);
            let macros = defs.copied().filter(|&id| self.defs[id].rust.is_macro);
            found.extend(macros.map(|id| (id, module)));
        }
        found.sort_unstable();
        for (id, module) in found {
            let def = &self.defs[id];
            for root in tree.outermost(module) {
                let in_crate = tree.macros.entry(root).or_default();
                in_crate.entry(def.name.clone()).or_default().push(id);
                if def.rust.is_exported && root != module {
                    tree.names(root, &def.name).defs.push(id);
                }
            }
        }
    }

    // --- use declarations -----------------------------------------------------

    /// The `use` declarations of a file, each in its module.
    fn add_rust_uses(&self, tree: &mut RustModules, file: &str) {
        let context = self.files.get(file);
        for import in context.map_or(&[][..], |context| &context.imports) {
            let Some(module) = tree.at(file, import.scope.0) else {
                continue;
            };
            let path = path_names(&import.source_module);
            let name = plain(&import.local_name);
            let index = tree.uses.len();
            if import.source_module.starts_with("::") {
                tree.modules[module].crates.push(index);
            }
            if is_wildcard("rs", import) {
                tree.modules[module].globs.push(index);
            } else {
                let names = tree.names(module, name);
                // The parser reports `mod store;` as an import too.
                let is_module = names.is_unseen_module || !names.modules.is_empty();
                if is_module && path == [name] {
                    continue;
                }
                names.uses.push(index);
            }
            tree.uses.push(Use {
                module,
                lines: import.scope,
                path,
                is_public: import.is_public,
                means: Meaning::default(),
            });
        }
    }

    /// Works out what every `use` means.
    fn follow_rust_uses(&mut self) {
        // First what the repository shows. What is still missing then is a
        // library's, or nothing that is visible declares it.
        // In between, those that lead to a name with alternatives, one of which
        // was found a round before the others.
        for (rounds, looks_again, knows_all) in [
            (MAX_ROUNDS, false, false),
            (MAX_ROUNDS_AGAIN, true, false),
            (MAX_ROUNDS, false, true),
        ] {
            for _ in 0..rounds {
                let found: Vec<(usize, Meaning)> = (0..self.rust.uses.len())
                    .filter_map(|index| {
                        Some((index, self.rust_use(index, looks_again, knows_all)?))
                    })
                    .collect();
                if found.is_empty() {
                    break;
                }
                for (index, means) in found {
                    self.rust.uses[index].means = means;
                }
            }
        }
    }

    /// What the `use` at `index` means, if that is not yet written down.
    fn rust_use(&self, index: usize, looks_again: bool, knows_all: bool) -> Option<Meaning> {
        let declared = &self.rust.uses[index];
        let is_glob = declared.path.last().is_some_and(|name| name == "*");
        let path = &declared.path[..declared.path.len() - usize::from(is_glob)];
        let place = Place {
            module: declared.module,
            line: declared.lines.0,
        };
        let search = Search {
            start: self.rust_use_start(place, path),
            asking: declared.module,
            of_use: Some(index),
            knows_all,
        };
        let mut found: Option<Meaning> = None;
        for namespace in NAMESPACES {
            let known = &declared.means[namespace as usize];
            if known.is_some() != looks_again || (is_glob && namespace != Namespace::Type) {
                continue;
            }
            let meaning = self.follow_rust_path(search, path, namespace);
            if meaning != *known && meaning.as_ref().is_some_and(|m| *m != Bound::Unknown) {
                let means = found.get_or_insert_with(|| declared.means.clone());
                means[namespace as usize] = meaning;
            }
        }
        found
    }

    /// Where a `use` path starts: in the module it is written in; before
    /// edition 2018 at the crate's root.
    fn rust_use_start(&self, place: Place, path: &[String]) -> Place {
        let is_keyword = |name: &String| matches!(name.as_str(), "crate" | "self" | "super" | "");
        let module = &self.rust.modules[place.module];
        let is_absolute = !path.first().is_some_and(is_keyword) && self.is_rust_2015(&module.file);
        match module.roots.first().filter(|_| is_absolute) {
            Some(&module) => Place { module, line: 0 },
            None => place,
        }
    }

    fn is_rust_2015(&self, file: &str) -> bool {
        let package = self.rust_crates.package_of(file);
        package.is_some_and(|package| package.is_edition_2015)
    }

    // --- paths ----------------------------------------------------------------

    /// What `path`, written at `site`, names: the last name in `namespace`, the
    /// ones before it as modules and types. `None` when a module of the
    /// project does not visibly declare it, or when a type does.
    fn rust_path(&self, site: &Site, path: &[String], namespace: Namespace) -> Option<Bound> {
        let start = Place {
            module: self.rust.at(site.file, site.line)?,
            line: site.line,
        };
        let search = Search {
            start,
            asking: start.module,
            of_use: None,
            knows_all: true,
        };
        self.follow_rust_path(search, path, namespace)
    }

    fn follow_rust_path(
        &self,
        search: Search,
        path: &[String],
        namespace: Namespace,
    ) -> Option<Bound> {
        let (first, mut rest) = path.split_first()?;
        let start = &self.rust.modules[search.start.module];
        let file = start.file.as_str();
        let mut found = match first.as_str() {
            "crate" | "$crate" if start.roots.is_empty() => {
                return self.rust_path_by_place(search, file, rest, namespace);
            }
            "crate" | "$crate" => Bound::RustModules(start.roots.clone()),
            "self" => Bound::RustModules(vec![search.start.module]),
            "super" => Bound::RustModules(start.outer.clone()),
            "" => {
                // `::store::open`: a crate, whatever the module declares.
                let (name, after) = rest.split_first()?;
                rest = after;
                self.rust_crate(search, name)
            }
            name => {
                let namespace = if rest.is_empty() {
                    namespace
                } else {
                    Namespace::Type
                };
                let named = self.rust_name(search.start, name, namespace, search.of_use);
                match named {
                    None if namespace != Namespace::Type => return None,
                    None => match self.rust_library(file, name) {
                        Some(library) => library,
                        // No glob import can bring it later on.
                        None if search.knows_all || !self.rust.known.contains(name) => {
                            Bound::External
                        }
                        None => return None,
                    },
                    Some(named) => named,
                }
            }
        };
        while let Some((name, after)) = rest.split_first() {
            rest = after;
            let namespace = if rest.is_empty() {
                namespace
            } else {
                Namespace::Type
            };
            found = match found {
                Bound::RustModules(from) => match name.as_str() {
                    "self" => Bound::RustModules(from),
                    "super" => {
                        let outer = from.iter().flat_map(|&m| &self.rust.modules[m].outer);
                        Bound::RustModules(outer.copied().collect())
                    }
                    name => self.rust_member(search.asking, &from, name, namespace)?,
                },
                Bound::External => return Some(Bound::External),
                // `use Shape::Circle;`
                Bound::Defs(enums) if search.of_use.is_some() && rest.is_empty() => {
                    return self.variant_of(&enums, name);
                }
                // What a type declares is not a name of a module.
                _ => return None,
            };
        }
        Some(found)
    }

    /// The crate that `::name` is; before edition 2018 a name at the root of
    /// the own crate.
    fn rust_crate(&self, search: Search, name: &str) -> Bound {
        let start = &self.rust.modules[search.start.module];
        if name == "self" {
            return Bound::RustModules(start.roots.clone());
        }
        let is_2015 = self.is_rust_2015(&start.file);
        let at_root = start.roots.first().filter(|_| is_2015).and_then(|&module| {
            let root = Place { module, line: 0 };
            self.rust_name(root, name, Namespace::Type, search.of_use)
        });
        at_root
            .or_else(|| self.rust_library(&start.file, name))
            .unwrap_or(Bound::External)
    }

    /// `path` below the root of a crate that has none in the index (a part of
    /// a repository): the module with the longest leading part of the path as
    /// its place, the nearest one, and what the rest names there.
    fn rust_path_by_place(
        &self,
        search: Search,
        file: &str,
        path: &[String],
        namespace: Namespace,
    ) -> Option<Bound> {
        for length in (1..=path.len()).rev() {
            let key = path[..length].join("/");
            let files = closest(file, &key, self.index.modules(&key, "rs"));
            let mut modules = files.iter().filter_map(|file| self.rust.in_file.get(file));
            if let Some(modules) = modules.next() {
                let from = std::iter::once("self".to_string());
                let path: Vec<String> = from.chain(path[length..].iter().cloned()).collect();
                let start = Place {
                    module: modules[0],
                    line: 0,
                };
                return self.follow_rust_path(Search { start, ..search }, &path, namespace);
            }
        }
        None
    }

    /// The library that code in `file` calls `name`, if the repository has it.
    fn rust_library(&self, file: &str, name: &str) -> Option<Bound> {
        let root = &self.rust_crates.named(file, name)?.library;
        Some(Bound::RustModules(vec![self.rust.in_file.get(root)?[0]]))
    }

    /// What the single name `name` means at `site` as a value or a macro, from
    /// the scopes around it: a function it is in, then the module.
    pub(super) fn rust_in_scope(
        &self,
        site: &Site,
        name: &str,
        namespace: Namespace,
    ) -> Option<Bound> {
        let name = plain(name);
        if let Some(nested) = self.rust_in_function(site, name, namespace) {
            return Some(nested);
        }
        let place = Place {
            module: self.rust.at(site.file, site.line)?,
            line: site.line,
        };
        self.rust_name(place, name, namespace, None)
    }

    /// The item `name` inside of a function around `site`, the innermost one.
    fn rust_in_function(&self, site: &Site, name: &str, namespace: Namespace) -> Option<Bound> {
        let items = self.rust.in_functions.get(site.file)?.get(name)?;
        let lines = |id: DefId| self.defs[id].enclosing_fn.unwrap_or_default();
        let is_here = |&&id: &&DefId| {
            let (first, last) = lines(id);
            first <= site.line && site.line <= last && self.defs[id].is_in(namespace)
        };
        let innermost = items.iter().filter(is_here).map(|&id| lines(id)).max()?;
        let here = items.iter().filter(is_here).copied();
        Some(Bound::Defs(
            here.filter(|&id| lines(id) == innermost).collect(),
        ))
    }

    /// What `name` means at `place`, the nearest scope first: a block around
    /// it, its module, the macros of its crate. In each scope a name comes
    /// before what a glob import brings.
    fn rust_name(
        &self,
        place: Place,
        name: &str,
        namespace: Namespace,
        except: Option<usize>,
    ) -> Option<Bound> {
        let module = &self.rust.modules[place.module];
        let lines = |index: usize| self.rust.uses[index].lines;
        let is_in_block = |&index: &usize| {
            let (first, last) = lines(index);
            lines(index) != module.lines
                && (first <= place.line && place.line <= last)
                && Some(index) != except
        };
        let names = module.names.get(name);
        let uses = names.into_iter().flat_map(|names| &names.uses).copied();
        let mut uses: Vec<usize> = uses.filter(is_in_block).collect();
        // The innermost block first.
        uses.sort_by_key(|&index| Reverse(lines(index).0));
        let globs = |is_wanted: &dyn Fn(&usize) -> bool| -> Vec<usize> {
            let globs = module.globs.iter().copied();
            globs.filter(is_wanted).collect()
        };
        let brought = |globs| self.rust_brought(place.module, place.module, globs, name, namespace);
        uses.iter()
            .find_map(|&index| self.rust.uses[index].meaning(namespace))
            .or_else(|| brought(globs(&is_in_block)))
            .or_else(|| {
                let declared =
                    self.rust_declared(place.module, place.module, name, namespace, except);
                let is_of_module = |&index: &usize| lines(index) == module.lines;
                self.or_brought(declared, || {
                    brought(globs(&|index| {
                        is_of_module(index) && Some(*index) != except
                    }))
                })
            })
            .or_else(|| {
                let is_macro = namespace == Namespace::Macro;
                self.rust_macro(place.module, name).filter(|_| is_macro)
            })
    }

    /// The member `name` of a module that code at `site` goes through.
    pub(super) fn rust_module_member(
        &self,
        site: &Site,
        from: &[ModuleId],
        name: &str,
        namespace: Namespace,
    ) -> Option<Bound> {
        let asking = self.rust.at(site.file, site.line)?;
        self.rust_member(asking, from, plain(name), namespace)
    }

    /// `name` as a member of the modules `from`, for code in `asking`. Of two
    /// modules of one name (`#[cfg(unix)] mod imp;`) either may be meant.
    fn rust_member(
        &self,
        asking: ModuleId,
        from: &[ModuleId],
        name: &str,
        namespace: Namespace,
    ) -> Option<Bound> {
        let mut found: Option<Bound> = None;
        for &module in from {
            let declared = self.rust_declared(asking, module, name, namespace, None);
            let member = self.or_brought(declared, || {
                let module_lines = self.rust.modules[module].lines;
                let globs = self.rust.modules[module].globs.iter().copied();
                let globs = globs.filter(|&index| self.rust.uses[index].lines == module_lines);
                self.rust_brought(asking, module, globs.collect(), name, namespace)
            });
            found = either(found, member);
        }
        found
    }

    /// What a module declares, else what its glob imports bring. Either may be
    /// meant where `#[cfg(windows)] fn open()` is next to `pub use unix::*;`.
    fn or_brought(
        &self,
        declared: Option<Bound>,
        brought: impl FnOnce() -> Option<Bound>,
    ) -> Option<Bound> {
        let is_conditional = |&id: &DefId| self.defs[id].rust.is_conditional;
        match &declared {
            Some(Bound::Defs(defs)) if defs.iter().all(is_conditional) => {
                either(declared, brought())
            }
            Some(_) => declared,
            None => brought(),
        }
    }

    /// What `module` itself declares or imports under `name` that code in
    /// `asking` can see; unknown when it has the name but does not show what
    /// it means.
    fn rust_declared(
        &self,
        asking: ModuleId,
        module: ModuleId,
        name: &str,
        namespace: Namespace,
        except: Option<usize>,
    ) -> Option<Bound> {
        let declared = &self.rust.modules[module];
        let names = declared.names.get(name)?;
        let sees_all = self.rust.is_within(asking, module);
        let defs: Vec<DefId> = names
            .defs
            .iter()
            .copied()
            .filter(|&id| {
                let item = &self.defs[id].rust;
                self.defs[id].is_in(namespace) && (sees_all || item.is_public || item.is_exported)
            })
            .collect();
        let mut found = (!defs.is_empty()).then_some(Bound::Defs(defs));
        if namespace == Namespace::Type {
            let modules = names.modules.iter().copied();
            let is_visible = |&m: &ModuleId| sees_all || self.rust.modules[m].is_public;
            let modules: Vec<ModuleId> = modules.filter(is_visible).collect();
            let unseen = names.is_unseen_module.then_some(Bound::Unknown);
            let modules = (!modules.is_empty()).then_some(Bound::RustModules(modules));
            found = either(found, modules.or(unseen));
        }
        if namespace == Namespace::Value {
            let value = names.values.last();
            found = found.or(value.map(|&value| Bound::Value(declared.file.clone(), value)));
        }
        // Beside a `use` that `#[cfg]` chooses instead.
        let uses = names.uses.iter().filter(|&&index| Some(index) != except);
        uses.map(|&index| &self.rust.uses[index])
            .filter(|import| import.lines == declared.lines && (sees_all || import.is_public))
            .fold(found, |found, import| {
                either(found, import.meaning(namespace))
            })
    }

    /// What the glob imports `globs` of `module` bring under `name` for code in
    /// `asking`, the nearest module first.
    fn rust_brought(
        &self,
        asking: ModuleId,
        module: ModuleId,
        globs: Vec<usize>,
        name: &str,
        namespace: Namespace,
    ) -> Option<Bound> {
        if globs.is_empty() || !self.rust.known.contains(name) {
            return None;
        }
        let mut seen: HashSet<ModuleId> = HashSet::new();
        let mut open = VecDeque::from([(module, globs)]);
        while let Some((module, globs)) = open.pop_front() {
            let mut found: Option<Bound> = None;
            for glob in globs.iter().map(|&index| &self.rust.uses[index]) {
                if !glob.is_public && !self.rust.is_within(asking, module) {
                    continue;
                }
                let targets = match &glob.means[Namespace::Type as usize] {
                    Some(Bound::RustModules(targets)) => targets,
                    Some(Bound::Defs(enums)) => {
                        found = either(found, self.variant_of(enums, name));
                        continue;
                    }
                    _ => continue,
                };
                for &target in targets {
                    if seen.len() >= MAX_GLOB_REACH || !seen.insert(target) {
                        continue;
                    }
                    let declared = self.rust_declared(asking, target, name, namespace, None);
                    if declared.is_some() {
                        found = either(found, declared);
                        continue;
                    }
                    let further = &self.rust.modules[target];
                    let is_of_module = |&index: &usize| {
                        let glob = &self.rust.uses[index];
                        glob.lines == further.lines
                    };
                    let globs: Vec<usize> =
                        further.globs.iter().copied().filter(is_of_module).collect();
                    if !globs.is_empty() {
                        open.push_back((target, globs));
                    }
                }
            }
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// The variant `name` of one of the types `enums`.
    fn variant_of(&self, enums: &[DefId], name: &str) -> Option<Bound> {
        let mut enums = enums.iter().copied();
        enums
            .find(|&id| self.has_variant(id, name))
            .map(Bound::Variant)
    }

    /// The macro `name` that code in `module` calls: of its file, else of a
    /// module around it, else of its crate, else of a crate that has
    /// `#[macro_use] extern crate` at the root.
    fn rust_macro(&self, module: ModuleId, name: &str) -> Option<Bound> {
        let crates = self.rust.outermost(module);
        let in_crate = |root| self.rust.macros.get(root)?.get(name);
        let macros = crates.iter().filter_map(in_crate).flatten().copied();
        let mut macros = joined(Vec::new(), macros.collect());
        if macros.is_empty() {
            let named = crates
                .iter()
                .flat_map(|&root| &self.rust.modules[root].crates);
            for &index in named {
                if let Some(Bound::RustModules(roots)) = &self.rust.uses[index].means[0] {
                    let of_crate = roots.iter().filter_map(in_crate).flatten().copied();
                    let exported = of_crate.filter(|&id| self.defs[id].rust.is_exported);
                    macros = joined(macros, exported.collect());
                }
            }
        }
        let files = self.rust.around(module);
        let files: Vec<&str> = files
            .map(|module| self.rust.modules[module].file.as_str())
            .collect();
        let nearest = files.iter().find_map(|file| {
            let is_here = |id: &&DefId| self.defs[**id].file == *file;
            macros.iter().find(is_here)
        });
        match nearest {
            Some(&id) => Some(Bound::Defs(vec![id])),
            None => (!macros.is_empty()).then_some(Bound::Defs(macros)),
        }
    }

    // --- types ----------------------------------------------------------------

    /// What `path` names at `site`, a module or a type, and the names after the
    /// type (`Item` in `Self::Item`), which are members of it. No module at
    /// all when the project does not show what it names.
    pub(super) fn rust_path_ty<'p>(
        &self,
        site: &Site,
        path: &'p [String],
        depth: u32,
    ) -> (Ty, &'p [String]) {
        if let Some((_, members)) = path.split_first().filter(|(first, _)| *first == "Self") {
            return (self.self_ty(site, depth).class(), members);
        }
        if let Some((first, members)) = path.split_first() {
            // `S::open()` for an `S: Store`. What `S::Item` is, only the type
            // that is put for `S` knows.
            if let Some(ty) = self.parameter_ty(site, first, depth) {
                return match members {
                    [] => (ty.class(), members),
                    _ => (Ty::RustModules(Vec::new()), &[]),
                };
            }
        }
        for length in (1..=path.len()).rev() {
            let (path, members) = path.split_at(length);
            let nested = match path {
                [name] => self.rust_in_function(site, name, Namespace::Type),
                _ => None,
            };
            match nested.or_else(|| self.rust_path(site, path, Namespace::Type)) {
                None => continue,
                Some(Bound::Defs(defs)) => return (self.one_of_defs(&defs, depth), members),
                Some(Bound::RustModules(modules)) if members.is_empty() => {
                    return (Ty::RustModules(modules), members);
                }
                Some(Bound::Variant(of)) => return (Ty::Class(of), members),
                Some(Bound::External) => return (Ty::External, &[]),
                Some(_) => break,
            }
        }
        (Ty::RustModules(Vec::new()), &[])
    }

    /// The struct, enum or trait that `declared` (`Repo`, `&store::Repo<T>`)
    /// means at `file:line`: what an `impl` block there is of. None for
    /// `impl<S: Store> Save for S`: that adds nothing to the trait `Store`.
    pub(super) fn rust_class_at(&self, file: &str, line: u32, declared: &str) -> Option<DefId> {
        let path = path_names(&type_name("rs", declared)?);
        let site = self.site_at(file, line)?;
        if matches!(&path[..], [name] if self.is_type_parameter(&site, name)) {
            return None;
        }
        let is_class = |ty: &Ty| match ty {
            Ty::Class(class) => Some(*class),
            _ => None,
        };
        match self.rust_path_ty(&site, &path, 0) {
            // Of two alternatives (`#[cfg(unix)] struct Pipe`) the first has
            // the methods of both.
            (Ty::OneOf(types), []) => types.iter().find_map(is_class),
            (ty, []) => is_class(&ty),
            _ => None,
        }
    }
}

impl Def {
    /// Whether its name is in `namespace`.
    fn is_in(&self, namespace: Namespace) -> bool {
        match namespace {
            Namespace::Type => self.is_class_like() || self.kind == SymbolKind::TypeAlias,
            Namespace::Value => self.is_callable() && !self.rust.is_macro,
            Namespace::Macro => self.rust.is_macro,
        }
    }
}

/// What a name means that has two meanings, of which `#[cfg]` chooses one.
/// What the repository shows comes before a library's.
fn either(found: Option<Bound>, more: Option<Bound>) -> Option<Bound> {
    match (found, more) {
        (Some(Bound::Defs(defs)), Some(Bound::Defs(more))) => Some(Bound::Defs(joined(defs, more))),
        (Some(Bound::RustModules(modules)), Some(Bound::RustModules(more))) => {
            Some(Bound::RustModules(joined(modules, more)))
        }
        (None | Some(Bound::Unknown | Bound::External), Some(more)) => Some(more),
        (found, _) => found,
    }
}

/// `known` and what `more` adds to it.
fn joined(mut known: Vec<usize>, more: Vec<usize>) -> Vec<usize> {
    for id in more {
        // With that many a call has no edge anyway.
        if known.len() > MAX_ALTERNATIVES {
            break;
        }
        if !known.contains(&id) {
            known.push(id);
        }
    }
    known
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeMap;

    use super::super::{CallResolutionStats, CallResolver, RustCrates};
    use crate::parser::{to_code_symbols, CallReference, SourceLanguage, SourceParser};

    /// What the calls in a Rust repository, given as (path, contents), resolve
    /// to: `caller → callee label`, both as `file:name`, and the counts.
    pub(in super::super) fn rust_calls(
        files: &[(&str, &str)],
    ) -> (Vec<String>, CallResolutionStats) {
        let mut resolver = CallResolver::new();
        let owned = |(path, text): &(&str, &str)| (path.to_string(), text.to_string());
        resolver.set_rust_crates(RustCrates::from_files(files.iter().map(owned)));
        let mut calls = Vec::new();
        let mut places = BTreeMap::new();
        for (path, source) in files.iter().filter(|(path, _)| path.ends_with(".rs")) {
            let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
            let parsed = parser.parse(source).unwrap();
            for symbol in to_code_symbols(&parsed.symbols, path, "repo") {
                resolver.register_symbol(&symbol);
                places.insert(symbol.uid, format!("{path}:{}", symbol.qualified_name));
            }
            resolver.register_file(
                path,
                &parsed.imports,
                &parsed.aliases,
                &parsed.bindings,
                &parsed.declared,
            );
            calls.extend(parsed.calls.into_iter().map(|call| CallReference {
                file: Some(path.to_string()),
                ..call
            }));
        }
        let mut found: Vec<String> = resolver
            .resolve_calls(&calls, "repo")
            .iter()
            .map(|edge| {
                let label = edge.metadata.rsplit(':').next().unwrap();
                let (from, to) = (&places[&edge.source_uid], &places[&edge.target_uid]);
                format!("{from} → {to} {label}")
            })
            .collect();
        found.sort();
        (found, resolver.stats().clone())
    }

    const STORE_CORE: [(&str, &str); 4] = [
        (
            "crates/store/Cargo.toml",
            "[package]\nname = \"store-core\"\nedition = \"2021\"",
        ),
        (
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nedition = \"2021\"\n[dependencies]\n\
             store-core = { path = \"../crates/store\" }\nshop = { path = \"../shop\" }",
        ),
        (
            "crates/store/src/lib.rs",
            "pub mod index;\npub use index::Index;\n\
             pub fn open_store() -> index::Index { index::Index::load() }\n\
             pub fn close_store() {}",
        ),
        (
            "crates/store/src/index.rs",
            "pub struct Index;\nimpl Index {\n pub fn load() -> Index { Index }\n \
             pub fn count(&self) -> usize { 0 }\n}\npub fn rebuild() {}",
        ),
    ];

    fn with_store_core<'a>(files: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        [&STORE_CORE[..], files].concat()
    }

    /// Rust: a crate of the workspace is no library (#262). It is named in a
    /// `use`, in the path of a call, and under another name.
    #[test]
    fn a_call_into_another_crate_of_the_workspace_has_an_edge() {
        let main = "use store_core::index::{rebuild, Index};
use store_core::open_store;
use store_core as shelf;
use serde::rebuild as derive;
fn main() {
    let store = open_store();
    rebuild();
    store_core::close_store();
    let index = Index::load();
    println!(\"{} {}\", store.count(), index.count());
    derive(store);
}
fn renamed() { shelf::Index::load(); }
fn glob() { use store_core::*; close_store(); }
";
        let files = with_store_core(&[("app/src/main.rs", main)]);
        assert_eq!(
            rust_calls(&files).0,
            [
                "app/src/main.rs:glob → crates/store/src/lib.rs:close_store import",
                "app/src/main.rs:main → crates/store/src/index.rs:Index.count exact",
                "app/src/main.rs:main → crates/store/src/index.rs:Index.load exact",
                "app/src/main.rs:main → crates/store/src/index.rs:rebuild import",
                "app/src/main.rs:main → crates/store/src/lib.rs:close_store import",
                "app/src/main.rs:main → crates/store/src/lib.rs:open_store import",
                "app/src/main.rs:renamed → crates/store/src/index.rs:Index.load exact",
                "crates/store/src/lib.rs:open_store → crates/store/src/index.rs:Index.load exact",
            ]
        );
    }

    /// Integration tests, examples and the package's own programs call its
    /// library by name.
    #[test]
    fn a_package_names_its_own_library() {
        let call = "use store_core::Index;\nfn run() { store_core::open_store(); Index::load(); }";
        let (edges, _) = rust_calls(&with_store_core(&[
            ("crates/store/tests/open.rs", call),
            ("crates/store/src/bin/shelf.rs", call),
        ]));
        for caller in ["tests/open.rs", "src/bin/shelf.rs"] {
            for callee in ["index.rs:Index.load exact", "lib.rs:open_store import"] {
                let edge = format!("crates/store/{caller}:run → crates/store/src/{callee}");
                assert!(edges.contains(&edge), "{edge} is not in {edges:#?}");
            }
        }
    }

    /// The first name of a path: a module of the file before a crate, a crate
    /// before a file that happens to have its name.
    #[test]
    fn a_module_of_the_file_comes_before_a_crate() {
        let (edges, _) = rust_calls(&with_store_core(&[
            (
                "app/src/lib.rs",
                "mod store_core;\nmod log;\nfn own() { store_core::open_store(); }",
            ),
            ("app/src/store_core.rs", "pub fn open_store() {}"),
            ("app/src/log.rs", "pub fn info() {}"),
            (
                "app/src/deep.rs",
                "use log::info;\nfn library() { info(); log::info(); ::store_core::close_store(); }",
            ),
        ]));
        let of_app: Vec<&String> = edges.iter().filter(|e| e.starts_with("app/")).collect();
        assert_eq!(
            of_app,
            [
                "app/src/deep.rs:library → crates/store/src/lib.rs:close_store import",
                "app/src/lib.rs:own → app/src/store_core.rs:open_store import",
            ]
        );
    }

    /// `a::b::deep()`, `crate::a::b::other()`, `super::…` and `self::…` follow
    /// the module tree (#238), inline modules too.
    #[test]
    fn a_rust_path_follows_the_module_tree() {
        let (edges, _) = rust_calls(&[
            (
                "src/main.rs",
                "mod a;\nfn main() {\n a::b::deep();\n a::shallow();\n crate::a::b::other();\n}\n\
                 fn helper() {}",
            ),
            (
                "src/a/mod.rs",
                "pub mod b;\npub fn shallow() { self::b::deep(); super::helper(); }",
            ),
            (
                "src/a/b.rs",
                "use super::shallow;\nmod c;\npub fn deep() { shallow(); crate::helper(); }\n\
                 pub fn other() { super::super::helper(); c::leaf(); imp::run(); }\n\
                 pub fn run() {}\n\
                 mod imp {\n pub fn run() { super::deep(); }\n}",
            ),
            (
                "src/a/b/c.rs",
                "use super::*;\npub fn leaf() { deep(); shallow(); }",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/a/b.rs:deep → src/a/mod.rs:shallow import",
                "src/a/b.rs:deep → src/main.rs:helper import",
                "src/a/b.rs:other → src/a/b.rs:run import",
                "src/a/b.rs:other → src/a/b/c.rs:leaf import",
                "src/a/b.rs:other → src/main.rs:helper import",
                "src/a/b.rs:run → src/a/b.rs:deep import",
                "src/a/b/c.rs:leaf → src/a/b.rs:deep import",
                "src/a/b/c.rs:leaf → src/a/mod.rs:shallow import",
                "src/a/mod.rs:shallow → src/a/b.rs:deep import",
                "src/a/mod.rs:shallow → src/main.rs:helper import",
                "src/main.rs:main → src/a/b.rs:deep import",
                "src/main.rs:main → src/a/b.rs:other import",
                "src/main.rs:main → src/a/mod.rs:shallow import",
            ]
        );
    }

    /// Any module can have an `impl` block of a type, in a directory of its own
    /// too.
    #[test]
    fn a_method_is_found_in_the_impl_block_of_another_module() {
        let (edges, _) = rust_calls(&[
            (
                "src/store.rs",
                "mod walk;\npub struct Store;\nimpl Store {\n pub fn open(&self) { self.walk(); }\n}",
            ),
            (
                "src/store/walk.rs",
                "use super::Store;\nimpl Store {\n pub fn walk(&self) { self.open(); }\n}",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/store.rs:Store.open → src/store/walk.rs:Store.walk exact",
                "src/store/walk.rs:Store.walk → src/store.rs:Store.open exact",
            ]
        );
    }

    /// `use super::*` brings the module `table` too, but not in place of the
    /// function of the file.
    #[test]
    fn an_item_of_the_file_comes_before_a_glob_import() {
        let (edges, _) = rust_calls(&[
            ("src/lib.rs", "mod table;"),
            (
                "src/table.rs",
                "pub struct Table;\nimpl Table {\n pub fn rows(&self) {}\n}\nmod tests {\n \
                 use super::*;\n fn table() -> Table { Table }\n \
                 fn run() {\n  let table = table();\n  table.rows();\n }\n}",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/table.rs:run → src/table.rs:Table.rows exact",
                "src/table.rs:run → src/table.rs:table name-match",
            ]
        );
    }

    /// `use shop::prelude::*` brings what the preludes bring that it is made
    /// of; that they import each other ends nowhere else.
    #[test]
    fn a_glob_import_leads_through_preludes() {
        let (edges, _) = rust_calls(&with_store_core(&[
            (
                "shop/Cargo.toml",
                "[package]\nname = \"shop\"\nedition = \"2021\"\n\
                 [dependencies]\nstore-core = { path = \"../crates/store\" }",
            ),
            ("shop/src/lib.rs", "mod cart;\nmod facade;\npub use facade::*;"),
            (
                "shop/src/facade.rs",
                "pub mod prelude {\n pub use crate::cart::prelude::*;\n}",
            ),
            (
                "shop/src/cart.rs",
                "use crate::prelude::*;\npub fn total() { tax(); }\n\
                 pub mod prelude {\n pub use super::total;\n pub use crate::cart::tax::*;\n \
                 pub use store_core::*;\n}\nmod tax;",
            ),
            ("shop/src/cart/tax.rs", "pub fn tax() {}"),
            (
                "app/src/main.rs",
                "use shop::prelude::*;\nfn main() { total(); tax(); close_store(); Index::load(); }",
            ),
        ]));
        let of_shop: Vec<&String> = edges.iter().filter(|e| !e.starts_with("crates")).collect();
        assert_eq!(
            of_shop,
            [
                "app/src/main.rs:main → crates/store/src/index.rs:Index.load exact",
                "app/src/main.rs:main → crates/store/src/lib.rs:close_store import",
                "app/src/main.rs:main → shop/src/cart.rs:total import",
                "app/src/main.rs:main → shop/src/cart/tax.rs:tax import",
                "shop/src/cart.rs:total → shop/src/cart/tax.rs:tax import",
            ]
        );
    }

    /// What a crate of the project does not visibly declare is unknown, not a
    /// library's: the answers say that something is missing.
    #[test]
    fn a_name_that_a_crate_does_not_show_is_no_library_call() {
        let source = "use store_core::generated;\n\
                      fn run() { generated(); store_core::made::by_macro(); serde::to_string(); }";
        let (edges, stats) = rust_calls(&with_store_core(&[("app/src/a.rs", source)]));
        assert!(!edges.iter().any(|edge| edge.starts_with("app/")));
        assert_eq!((stats.unresolved, stats.library), (2, 1));
    }

    /// The edges from a repository with one crate.
    fn edges_of(files: &[(&str, &str)]) -> Vec<String> {
        rust_calls(files).0
    }

    /// `write!()` calls no function `write` (#269). A macro is found by its
    /// name in its crate, or by a path or an import where it is exported.
    #[test]
    fn a_macro_is_not_the_function_of_its_name() {
        let edges = edges_of(&with_store_core(&[
            (
                "app/src/lib.rs",
                "mod show;\nmacro_rules! check { () => {} }\n\
                 fn run() { check!(); write!(out, \"\"); shelf::ensure!(); format!(\"\"); }\n\
                 fn write() {}\nfn format() {}\nmod shelf {\n fn ensure() {}\n}",
            ),
            (
                "app/src/show.rs",
                "use super::*;\nuse store_core::audit;\n\
                 fn show() { check!(); audit!(); store_core::audit!(); write!(out, \"\"); }",
            ),
            (
                "crates/store/src/macros.rs",
                "#[macro_export]\nmacro_rules! audit { () => {} }\n\
                 macro_rules! private { () => {} }",
            ),
            (
                "app/src/bin/tool.rs",
                "#[macro_use]\nextern crate store_core;\nmod log { fn log() { audit!(); private!(); } }",
            ),
            ("app/src/bin/other.rs", "fn other() { audit!(); }"),
        ]));
        assert_eq!(
            of(&edges, "app/"),
            [
                "app/src/bin/tool.rs:log → crates/store/src/macros.rs:audit name-match",
                "app/src/lib.rs:run → app/src/lib.rs:check name-match",
                "app/src/show.rs:show → app/src/lib.rs:check name-match",
                "app/src/show.rs:show → crates/store/src/macros.rs:audit import",
            ]
        );
    }

    fn of<'a>(edges: &'a [String], caller: &str) -> Vec<&'a str> {
        let edges = edges.iter().map(String::as_str);
        edges.filter(|edge| edge.starts_with(caller)).collect()
    }

    /// The items of `mod tests` are not those of the file: only a path or an
    /// import leads into it, or out of it.
    #[test]
    fn an_inline_module_is_a_scope_of_its_own() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "pub fn run() { helper(); LIMIT.check(); }\nfn open() {}\n\
             #[cfg(test)]\nmod tests {\n const LIMIT: super::Limit = super::Limit;\n fn helper() {}\n \
             fn test() { helper(); open(); super::run(); LIMIT.check(); }\n \
             mod deep {\n use super::super::open;\n fn test() { open(); super::helper(); }\n }\n}\n\
             pub struct Limit;\nimpl Limit { pub fn check(&self) {} }",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:test → src/lib.rs:Limit.check exact",
                "src/lib.rs:test → src/lib.rs:helper import",
                "src/lib.rs:test → src/lib.rs:helper name-match",
                "src/lib.rs:test → src/lib.rs:open name-match",
                "src/lib.rs:test → src/lib.rs:run import",
            ]
        );
    }

    /// `src/time.rs` is a module of the library that declares it, not of the
    /// program next to it; there `time` is the library of that name. An
    /// integration test is no module either.
    #[test]
    fn a_file_is_a_module_where_it_is_declared() {
        let edges = edges_of(&[
            (
                "Cargo.toml",
                "[package]\nname = \"shop\"\nedition = \"2021\"",
            ),
            ("src/lib.rs", "pub mod time;\npub mod store;"),
            ("src/time.rs", "pub fn sleep() {}"),
            ("src/store.rs", "pub fn open() { crate::time::sleep(); }"),
            (
                "src/main.rs",
                "fn main() { time::sleep(); shop::time::sleep(); }",
            ),
            ("tests/store.rs", "fn open() {}\nfn check() { open(); }"),
            (
                "tests/all.rs",
                "fn check() { store::open(); shop::store::open(); }",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/main.rs:main → src/time.rs:sleep import",
                "src/store.rs:open → src/time.rs:sleep import",
                "tests/all.rs:check → src/store.rs:open import",
                "tests/store.rs:check → tests/store.rs:open name-match",
            ]
        );
        let lines_of_main = rust_calls(&[
            (
                "Cargo.toml",
                "[package]\nname = \"shop\"\nedition = \"2021\"",
            ),
            ("src/lib.rs", "pub mod time;"),
            ("src/time.rs", "pub fn sleep() {}"),
            ("src/main.rs", "fn main() { time::sleep(); }"),
        ]);
        assert_eq!(lines_of_main.0, [""; 0]);
        assert_eq!(lines_of_main.1.library, 1);
    }

    /// `super::super` is the module two above, `self` the own one.
    #[test]
    fn super_leads_one_module_up_each_time() {
        let edges = edges_of(&[
            ("src/lib.rs", "mod a;\npub fn run() {}"),
            ("src/a.rs", "mod b;\npub fn run() {}"),
            (
                "src/a/b.rs",
                "use super::super::run;\nfn far() { run(); super::super::run(); }\n\
                 fn near() { super::run(); self::own(); }\nfn own() {}",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/a/b.rs:far → src/lib.rs:run import",
                "src/a/b.rs:near → src/a.rs:run import",
                "src/a/b.rs:near → src/a/b.rs:own import",
            ]
        );
    }

    /// `store.close()` calls a method, also where a crate is named `store`.
    #[test]
    fn a_variable_is_no_module() {
        let edges = edges_of(&with_store_core(&[(
            "app/src/main.rs",
            "fn run(state: State) { let State { store_core, .. } = state; store_core.close_store(); }\n\
             fn path() { store_core::close_store(); }",
        )]));
        assert_eq!(
            of(&edges, "app/"),
            ["app/src/main.rs:path → crates/store/src/lib.rs:close_store import"]
        );
    }

    /// A glob import brings what its module shows: a private function only to
    /// the modules below.
    #[test]
    fn a_glob_import_brings_what_is_visible() {
        let edges = edges_of(&[
            ("src/lib.rs", "mod a;\nmod b;"),
            (
                "src/a.rs",
                "fn hidden() {}\npub fn shown() {}\nmod inner {\n use super::*;\n \
                 fn below() { hidden(); shown(); }\n}",
            ),
            (
                "src/b.rs",
                "use crate::a::*;\nfn beside() { hidden(); shown(); crate::a::hidden(); }",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/a.rs:below → src/a.rs:hidden name-match",
                "src/a.rs:below → src/a.rs:shown name-match",
                "src/b.rs:beside → src/a.rs:shown import",
            ]
        );
    }

    /// Before edition 2018 a `use` path starts at the root of the crate.
    #[test]
    fn before_edition_2018_a_use_path_starts_at_the_root() {
        let edges = edges_of(&[
            (
                "shop/Cargo.toml",
                "[package]\nname = \"shop\"\n[dependencies]\nstore = { path = \"../store\" }",
            ),
            ("shop/src/lib.rs", "mod store;\nmod cart;"),
            ("shop/src/store.rs", "pub fn open() {}"),
            (
                "shop/src/cart.rs",
                "use store::open;\nfn run() { open(); ::store::open(); }",
            ),
            ("store/Cargo.toml", "[package]\nname = \"store\""),
            ("store/src/lib.rs", "pub fn open() {}"),
        ]);
        assert_eq!(
            edges,
            ["shop/src/cart.rs:run → shop/src/store.rs:open import"]
        );
    }

    /// The type of an `impl` block is the one its name means there: a type of
    /// a library gets no methods of a namesake in the project, or gives any.
    #[test]
    fn an_impl_block_is_of_the_type_its_name_means() {
        let edges = edges_of(&[
            ("src/lib.rs", "mod client;\nmod ext;\nmod other;"),
            (
                "src/client.rs",
                "pub struct Client;\nimpl Client {\n pub fn send(&self) {}\n \
                 pub fn run(&self) { self.send(); }\n}",
            ),
            (
                "src/ext.rs",
                "use reqwest::Client;\ntrait SendExt { fn send(&self); }\n\
                 impl SendExt for Client { fn send(&self) {} }",
            ),
            (
                "src/other.rs",
                "pub struct Client;\nimpl Client {\n pub fn send(&self) {}\n}\n\
                 impl crate::client::Client {\n pub fn twice(&self) { self.send(); }\n}",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/client.rs:Client.run → src/client.rs:Client.send exact",
                "src/other.rs:crate::client::Client.twice → src/client.rs:Client.send exact",
            ]
        );
    }

    /// Preludes that import each other show all of their names, whichever is
    /// asked first, and a file's own `use super::*` counts next to that of a
    /// module in it.
    #[test]
    fn glob_imports_in_a_circle_show_all_names() {
        let files = [
            ("src/lib.rs", "mod a;\nmod b;\nmod c;\npub fn root() {}"),
            (
                "src/a.rs",
                "pub use crate::b::*;\npub fn of_a() { of_b(); of_c(); }",
            ),
            (
                "src/b.rs",
                "pub use crate::c::*;\npub fn of_b() { of_a(); of_c(); }",
            ),
            (
                "src/c.rs",
                "pub use crate::a::*;\nuse super::*;\npub fn of_c() { of_a(); of_b(); root(); }\n\
                 mod tests {\n fn test() { root(); }\n}",
            ),
        ];
        let expected = [
            "src/a.rs:of_a → src/b.rs:of_b import",
            "src/a.rs:of_a → src/c.rs:of_c import",
            "src/b.rs:of_b → src/a.rs:of_a import",
            "src/b.rs:of_b → src/c.rs:of_c import",
            "src/c.rs:of_c → src/a.rs:of_a import",
            "src/c.rs:of_c → src/b.rs:of_b import",
            "src/c.rs:of_c → src/lib.rs:root import",
        ];
        assert_eq!(edges_of(&files), expected);
        let mut reversed = files;
        reversed.reverse();
        assert_eq!(edges_of(&reversed), expected);
    }

    /// A name that is imported by itself comes before what a glob import
    /// brings, however long the way to it is.
    #[test]
    fn a_named_import_comes_before_a_glob_import() {
        let edges = edges_of(&[
            (
                "src/lib.rs",
                "mod a;\nmod b;\nmod c;\nmod facade;\nmod user;",
            ),
            ("src/a.rs", "pub fn open() {}\npub fn close() {}"),
            ("src/b.rs", "pub fn open() {}\npub fn close() {}"),
            (
                "src/c.rs",
                "pub use crate::a::open as first;\npub use first as open;",
            ),
            (
                "src/facade.rs",
                "pub use crate::b::*;\npub use crate::c::open;\npub use generated::close;",
            ),
            (
                "src/user.rs",
                "use crate::facade::{close, open};\nfn run() { open(); close(); }",
            ),
        ]);
        assert_eq!(edges, ["src/user.rs:run → src/a.rs:open import"]);
    }

    /// Thousands of files that import from the next one end in no overflow.
    #[test]
    fn a_long_chain_of_imports_ends() {
        let names: Vec<String> = (0..600).map(|i| format!("src/m{i}.rs")).collect();
        let texts: Vec<String> = (1..=600)
            .map(|next| {
                format!(
                    "pub use crate::m{next}::*;\npub use m{next}::x::*;\nfn run() {{ last(); }}"
                )
            })
            .collect();
        let root: String = (0..600).map(|i| format!("mod m{i};\n")).collect();
        let mut files = vec![("src/lib.rs", root.as_str())];
        files.extend(
            names
                .iter()
                .map(String::as_str)
                .zip(texts.iter().map(String::as_str)),
        );
        assert_eq!(edges_of(&files), [""; 0]);
    }

    /// `#[path]` says where the file is; of two modules for two systems either
    /// may be meant.
    #[test]
    fn a_module_may_have_its_file_elsewhere() {
        let edges = edges_of(&[
            (
                "src/lib.rs",
                "#[cfg(unix)]\n#[path = \"unix.rs\"]\nmod imp;\n\
                 #[cfg(windows)]\n#[path = \"sys/windows.rs\"]\nmod imp;\n\
                 fn run() { imp::open(); imp::only_unix(); }",
            ),
            ("src/unix.rs", "pub fn open() {}\npub fn only_unix() {}"),
            ("src/sys/windows.rs", "pub fn open() {}"),
        ]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:run → src/sys/windows.rs:open ambiguous",
                "src/lib.rs:run → src/unix.rs:only_unix import",
                "src/lib.rs:run → src/unix.rs:open ambiguous",
            ]
        );
    }

    /// `#[cfg]` decides which of two imports, types or glob imports counts. The
    /// call may mean either, so it is not `exact`.
    #[test]
    fn a_name_with_alternatives_leads_to_each() {
        let lock = "pub struct Lock;\nimpl Lock {\n pub fn new() -> Self { Lock }\n \
                    pub fn hold(&self) -> Held { Held }\n}\n\
                    pub struct Held;\nimpl Held { pub fn free(&self) {} }";
        let alternatives = [
            // Two imports of one name.
            "mod fast;\nmod plain;\n#[cfg(fast)]\nuse fast::Lock;\n#[cfg(not(fast))]\nuse plain::Lock;",
            // Two glob imports.
            "mod fast;\nmod plain;\n#[cfg(fast)]\nuse fast::*;\n#[cfg(not(fast))]\nuse plain::*;",
            // Two modules of one name.
            "#[cfg(fast)]\n#[path = \"fast.rs\"]\nmod imp;\n#[cfg(not(fast))]\n\
             #[path = \"plain.rs\"]\nmod imp;\nuse imp::Lock;",
        ];
        for names in alternatives {
            let code = format!(
                "{names}\nstruct Queue {{ lock: Lock }}\nimpl Queue {{\n \
                 fn pop(&self) {{ let held = self.lock.hold(); held.free(); }}\n}}\n\
                 fn start() {{ Lock::new(); }}"
            );
            let files = [
                ("src/lib.rs", &code[..]),
                ("src/fast.rs", lock),
                ("src/plain.rs", lock),
            ];
            assert_eq!(
                edges_of(&files),
                [
                    "src/lib.rs:Queue.pop → src/fast.rs:Held.free ambiguous",
                    "src/lib.rs:Queue.pop → src/fast.rs:Lock.hold ambiguous",
                    "src/lib.rs:Queue.pop → src/plain.rs:Held.free ambiguous",
                    "src/lib.rs:Queue.pop → src/plain.rs:Lock.hold ambiguous",
                    "src/lib.rs:start → src/fast.rs:Lock.new ambiguous",
                    "src/lib.rs:start → src/plain.rs:Lock.new ambiguous",
                ],
                "{names}"
            );
        }
    }

    /// Two declarations of a type share the methods of one `impl` block, and
    /// the repository's alternative comes before a library's.
    #[test]
    fn alternatives_with_one_meaning_in_the_repository_are_certain() {
        let edges = edges_of(&[
            (
                "src/lib.rs",
                "mod sync;\n#[cfg(small)]\nstruct Size(u8);\n#[cfg(not(small))]\nstruct Size(u64);\n\
                 impl Size { fn grow(&self) {} }\n\
                 #[cfg(std)]\nuse std::sync::Mutex;\n#[cfg(not(std))]\nuse sync::Mutex;\n\
                 fn run(size: Size, lock: Mutex) { size.grow(); lock.lock(); }",
            ),
            (
                "src/sync.rs",
                "pub struct Mutex;\nimpl Mutex { pub fn lock(&self) {} }",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:run → src/lib.rs:Size.grow exact",
                "src/lib.rs:run → src/sync.rs:Mutex.lock exact",
            ]
        );
    }

    /// A `use` or an item in a function is visible there, and nowhere else.
    #[test]
    fn what_a_function_imports_or_declares_is_its_own() {
        let edges = edges_of(&[
            (
                "src/lib.rs",
                "mod a;\nfn with() {\n use a::open;\n open();\n inner();\n fn inner() {}\n}\n\
                 fn without() { open(); inner(); }",
            ),
            ("src/a.rs", "pub fn open() {}"),
        ]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:with → src/a.rs:open import",
                "src/lib.rs:with → src/lib.rs:inner name-match",
            ]
        );
    }

    /// The members of an `impl` in a function are not names of the function; a
    /// function in a method is.
    #[test]
    fn what_an_impl_in_a_function_has_belongs_to_its_type() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "pub struct Item;\nimpl Item { pub fn new() {} }\n\
             pub struct Other;\nimpl Other { pub fn new() {} }\n\
             fn read() {}\n\
             fn checks() {\n struct Source;\n impl Iterator for Source {\n  type Item = Other;\n  \
             fn next(&mut self) -> Option<Other> { None }\n }\n \
             impl Source {\n  fn read(&self) {}\n }\n Item::new();\n read();\n}\n\
             impl Item {\n fn write(&self) {\n  struct Line;\n  impl Line {\n   fn end(&self) {}\n  }\n  \
             fn escape() {}\n  escape();\n  Line.end();\n }\n}",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:Item.write → src/lib.rs:Item.escape name-match",
                "src/lib.rs:Item.write → src/lib.rs:Line.end exact",
                "src/lib.rs:checks → src/lib.rs:Item.new exact",
                "src/lib.rs:checks → src/lib.rs:read name-match",
            ]
        );
    }

    /// The types in a signature are those around the function.
    #[test]
    fn a_signature_does_not_see_what_the_function_imports() {
        let config = "pub struct Config;\nimpl Config {\n pub fn check(&self) {}\n}";
        let code = format!(
            "mod proto;\n{config}\n\
             fn encode(config: &Config) -> Config {{\n use proto::*;\n config.check();\n Config\n}}\n\
             fn run(config: &Config) {{\n encode(config).check();\n}}"
        );
        assert_eq!(
            edges_of(&[("src/lib.rs", &code), ("src/proto.rs", config)]),
            [
                "src/lib.rs:encode → src/lib.rs:Config.check exact",
                "src/lib.rs:run → src/lib.rs:Config.check exact",
                "src/lib.rs:run → src/lib.rs:encode name-match",
            ]
        );
    }

    /// Where the file of a module is depends on how its own file is named.
    #[test]
    fn a_file_named_by_path_has_its_modules_next_to_it() {
        let open = "pub fn open() {}";
        let edges = edges_of(&[
            (
                "src/lib.rs",
                "#[path = \"unix/pipe.rs\"]\nmod pipe;\nmod chmod;\n\
                 #[path = \"platform\"]\nmod os { pub mod linux; }\n\
                 #[cfg_attr(unix, path = \"net/unix.rs\")]\nmod net;\n\
                 fn run() { os::linux::open(); net::open(); }",
            ),
            ("src/unix/pipe.rs", "mod sys;\nfn run() { sys::open(); }"),
            ("src/unix/sys.rs", open),
            ("src/unix/pipe/sys.rs", open),
            ("src/chmod.rs", "mod sys;\nfn run() { sys::open(); }"),
            ("src/chmod/sys.rs", open),
            ("src/sys.rs", open),
            ("src/platform/linux.rs", open),
            ("src/net.rs", open),
            ("src/net/unix.rs", open),
        ]);
        assert_eq!(
            edges,
            [
                "src/chmod.rs:run → src/chmod/sys.rs:open import",
                "src/lib.rs:run → src/net.rs:open ambiguous",
                "src/lib.rs:run → src/net/unix.rs:open ambiguous",
                "src/lib.rs:run → src/platform/linux.rs:open import",
                "src/unix/pipe.rs:run → src/unix/sys.rs:open import",
            ]
        );
    }

    /// An alternative may be declared where the other one is imported, may be
    /// longer to find, and may be a field.
    #[test]
    fn alternatives_of_every_form_are_found() {
        let lock = "pub fn open() {}\npub struct Lock;\nimpl Lock { pub fn hold(&self) {} }";
        let declared = "#[cfg(fast)]\npub use crate::fast::{open, Lock};\n#[cfg(not(fast))]\n\
                        pub fn open() {}\n#[cfg(not(fast))]\npub struct Lock;\n#[cfg(not(fast))]\n\
                        impl Lock { pub fn hold(&self) {} }";
        let files = [
            ("src/fast.rs", lock),
            ("src/plain/mod.rs", "mod imp;\npub use imp::Lock;"),
            ("src/plain/imp.rs", lock),
            ("src/declared.rs", declared),
            (
                "src/longer.rs",
                "#[cfg(fast)]\npub use crate::fast::Lock;\n#[cfg(not(fast))]\npub use crate::plain::Lock;",
            ),
            (
                "src/lib.rs",
                "mod fast;\nmod plain;\nmod declared;\nmod longer;\n\
                 mod a { use crate::declared::{open, Lock}; fn run(lock: Lock) { open(); lock.hold(); } }\n\
                 mod b { use crate::longer::Lock; fn run(lock: Lock) { lock.hold(); } }\n\
                 mod c {\n struct Queue {\n  #[cfg(fast)]\n  lock: crate::fast::Lock,\n  #[cfg(not(fast))]\n  \
                 lock: crate::plain::Lock,\n }\n impl Queue { fn run(&self) { self.lock.hold(); } }\n}",
            ),
        ];
        assert_eq!(
            edges_of(&files),
            [
                "src/lib.rs:Queue.run → src/fast.rs:Lock.hold ambiguous",
                "src/lib.rs:Queue.run → src/plain/imp.rs:Lock.hold ambiguous",
                "src/lib.rs:run → src/declared.rs:Lock.hold ambiguous",
                "src/lib.rs:run → src/declared.rs:open ambiguous",
                "src/lib.rs:run → src/fast.rs:Lock.hold ambiguous",
                "src/lib.rs:run → src/fast.rs:Lock.hold ambiguous",
                "src/lib.rs:run → src/fast.rs:open ambiguous",
                "src/lib.rs:run → src/plain/imp.rs:Lock.hold ambiguous",
            ]
        );
    }

    /// An item under `#[cfg]` may leave its place to what a glob import brings.
    #[test]
    fn a_glob_import_is_an_alternative_to_an_item_with_a_condition() {
        let edges = edges_of(&[
            (
                "src/lib.rs",
                "mod unix;\n#[cfg(unix)]\npub use unix::*;\n\
                 #[cfg(not(unix))]\npub fn open() {}\npub fn close() {}\n\
                 fn run() { open(); close(); }\n\
                 mod inner {\n use crate::{close, open};\n fn imported() { open(); close(); }\n}",
            ),
            ("src/unix.rs", "pub fn open() {}\npub fn close() {}"),
        ]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:imported → src/lib.rs:close name-match",
                "src/lib.rs:imported → src/lib.rs:open ambiguous",
                "src/lib.rs:imported → src/unix.rs:open ambiguous",
                "src/lib.rs:run → src/lib.rs:close name-match",
                "src/lib.rs:run → src/lib.rs:open ambiguous",
                "src/lib.rs:run → src/unix.rs:open ambiguous",
            ]
        );
    }

    /// What only the name of a trait's method says stays a guess, and none
    /// where the library has a method of the name. Of two traits with such a
    /// method either may be in scope.
    #[test]
    fn a_method_of_a_trait_is_no_certain_target() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "#[cfg(unix)]\nstruct Pipe(u8);\n#[cfg(windows)]\nstruct Pipe(u8, u8);\n\
             impl std::io::Write for Pipe { fn flush(&mut self) {} }\n\
             trait Sink { fn write_all(&mut self); fn write_line(&mut self); }\n\
             fn send(pipe: &mut Pipe) { pipe.write_all(); pipe.write_line(); }\n\
             trait Named { fn name(&self) {} }\ntrait Titled { fn name(&self) {} }\n\
             struct Book;\nimpl Named for Book {}\nimpl Titled for Book {}\n\
             fn print(book: &Book) { book.name(); }",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:print → src/lib.rs:Named.name ambiguous",
                "src/lib.rs:print → src/lib.rs:Titled.name ambiguous",
                "src/lib.rs:send → src/lib.rs:Sink.write_line name-match",
            ]
        );
    }

    /// `use Shape::*` brings the variants, not a struct of that name; a variant,
    /// a copy and a pointer have the methods of the type.
    #[test]
    fn variants_copies_and_pointers_are_of_their_type() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "use std::sync::Arc;\nstruct Circle(u8);\nenum Shape { Circle(u8), Dot }\n\
             impl Shape { fn area(&self) {} }\n\
             fn wrap() {\n use Shape::*;\n Circle(1);\n}\n\
             fn plain() { Circle(1); }\n\
             fn dot() { Shape::Dot.area(); }\n\
             fn circle() { let shape = Shape::Circle(1); shape.area(); }\n\
             fn copy(shape: &Shape) { let copy = shape.clone(); copy.area(); }\n\
             fn made() { let shape = Arc::new(Shape::Dot); shape.clone().area(); }\n\
             fn usual() { let shape = Shape::default(); shape.area(); }\n\
             fn held(shape: std::rc::Rc<Shape>) { shape.area(); }\n\
             fn kept(shape: Box<std::cell::Ref<'_, Shape>>) { shape.area(); }\n\
             trait Paint { fn paint(&self); }\n\
             fn drawn(shape: Arc<dyn Paint + Send + Sync>) { shape.paint(); }\n\
             struct Sheet { shape: Arc<Shape> }\n\
             impl Sheet { fn area(&self) { self.shape.area(); } }",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:Sheet.area → src/lib.rs:Shape.area exact",
                "src/lib.rs:circle → src/lib.rs:Shape.area exact",
                "src/lib.rs:copy → src/lib.rs:Shape.area exact",
                "src/lib.rs:dot → src/lib.rs:Shape.area exact",
                "src/lib.rs:drawn → src/lib.rs:Paint.paint exact",
                "src/lib.rs:held → src/lib.rs:Shape.area exact",
                "src/lib.rs:kept → src/lib.rs:Shape.area exact",
                "src/lib.rs:made → src/lib.rs:Shape.area exact",
                "src/lib.rs:plain → src/lib.rs:Circle name-match",
                "src/lib.rs:usual → src/lib.rs:Shape.area exact",
            ]
        );
    }

    /// A value whose type is a type parameter has the methods of its traits,
    /// whichever item asks for them, and no others.
    #[test]
    fn a_type_parameter_stands_for_its_traits() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "pub trait Store {\n fn new() -> Self;\n fn open(&self);\n fn disk(&self) -> &Disk;\n}\n\
             pub struct Disk;\nimpl Disk {\n fn open(&self) {}\n fn spin(&self) {}\n}\n\
             pub struct Wheel;\nimpl Wheel {\n fn open(&self) {}\n fn spin(&self) {}\n fn roll(&self) {}\n}\n\
             impl Server<Wheel, Wheel> {\n fn wheels(&self) { self.store.open(); self.store.roll(); }\n}\n\
             struct Server<S: Send, D> { store: S, disk: std::sync::Arc<D> }\n\
             impl<S: Store + Send, D> Server<S, D> where D: Store {\n \
             fn run(&self) { self.store.open(); }\n \
             fn turn(&self) { self.store.disk().spin(); }\n \
             fn shared(&self) { self.disk.open(); }\n}\n\
             impl<T> Cell<T> {\n fn get(&self, value: T) where T: Store { value.open(); }\n}\n\
             struct Cell<T>(T);\n\
             fn bound<S: Store>(store: S) { store.open(); }\n\
             fn asked<S>(store: &mut S) where S: Clone + Store { store.open(); }\n\
             fn made<S: Store>() { S::new(); }\n\
             fn named<Disk: Store>(disk: Disk) { disk.open(); }\n\
             fn library<S: std::io::Read>(store: S) { store.open(); }\n\
             fn inner<S: Iterator>(store: S::Item) { S::Item::open(); }",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:Cell.get → src/lib.rs:Store.open exact",
                "src/lib.rs:Server.run → src/lib.rs:Store.open exact",
                "src/lib.rs:Server.shared → src/lib.rs:Store.open exact",
                "src/lib.rs:Server.turn → src/lib.rs:Disk.spin exact",
                "src/lib.rs:Server.turn → src/lib.rs:Store.disk exact",
                "src/lib.rs:Server.wheels → src/lib.rs:Wheel.roll name-match",
                "src/lib.rs:asked → src/lib.rs:Store.open exact",
                "src/lib.rs:bound → src/lib.rs:Store.open exact",
                "src/lib.rs:made → src/lib.rs:Store.new exact",
                "src/lib.rs:named → src/lib.rs:Store.open exact",
            ]
        );
    }

    /// `impl Save for &S` says how references save. It gives the trait no
    /// second `save`, and `self` in it has what `S` has.
    #[test]
    fn an_impl_for_a_type_parameter_adds_nothing_to_its_trait() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "trait Store { fn open(&self); fn reopen(&self) { self.open(); } }\n\
             trait Save { fn save(&self); fn twice(&self) { self.save(); } }\n\
             impl<S: Store> Store for &S { fn open(&self) { (*self).open(); } }\n\
             impl<S> Save for S where S: Store { fn save(&self) { self.open(); self.twice(); Self::reopen(self); } }",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:&S.open → src/lib.rs:Store.open exact",
                "src/lib.rs:S.save → src/lib.rs:Save.twice name-match",
                "src/lib.rs:S.save → src/lib.rs:Store.open exact",
                "src/lib.rs:S.save → src/lib.rs:Store.reopen exact",
                "src/lib.rs:Save.twice → src/lib.rs:Save.save exact",
                "src/lib.rs:Store.reopen → src/lib.rs:Store.open exact",
            ]
        );
    }

    /// `let line = line.trim();`: the value still means the `line` before.
    #[test]
    fn a_variable_begins_after_its_value() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "struct Line;\nimpl Line {\n fn cut(&self) -> Word { Word }\n}\n\
             struct Word;\nimpl Word {\n fn cut(&self) {}\n fn size(&self) {}\n}\n\
             fn line() -> Line { Line }\n\
             fn run() {\n let line = line();\n let line = line\n  .cut();\n line.size();\n}\n\
             fn each(line: Line) {\n if let Some(line) = line.cut() {\n  drop(line);\n }\n}\n\
             fn all(line: Line) {\n for line in line.cut() {\n  drop(line);\n }\n}",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:all → src/lib.rs:Line.cut exact",
                "src/lib.rs:each → src/lib.rs:Line.cut exact",
                "src/lib.rs:run → src/lib.rs:Line.cut exact",
                "src/lib.rs:run → src/lib.rs:Word.size exact",
                "src/lib.rs:run → src/lib.rs:line name-match",
            ]
        );
    }

    /// A variable ends with its block, and a constant of an `impl` is no name
    /// of the module.
    #[test]
    fn a_name_ends_with_its_block() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "struct A;\nimpl A { fn go(&self) {} }\nstruct B;\nimpl B {\n const USUAL: B = B;\n \
             fn go(&self) {}\n}\nconst USUAL: A = A;\n\
             fn constant() { USUAL.go(); }\n\
             fn block(a: A) {\n {\n  let a = B;\n  a.go();\n }\n a.go();\n}\n\
             fn arm(a: A, b: Option<B>) {\n if let Some(a) = b {\n  a.other();\n }\n a.go();\n}\n\
             fn other(a: A, b: Option<B>) {\n if let Some(a) = b {\n  a.other();\n } else {\n  a.go();\n }\n}",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:arm → src/lib.rs:A.go exact",
                "src/lib.rs:block → src/lib.rs:A.go exact",
                "src/lib.rs:block → src/lib.rs:B.go exact",
                "src/lib.rs:constant → src/lib.rs:A.go exact",
                "src/lib.rs:other → src/lib.rs:A.go exact",
            ]
        );
    }

    /// Neither thousands of methods in one file nor hundreds of alternatives
    /// take longer than their number.
    #[test]
    fn large_files_and_many_alternatives_take_no_time() {
        let methods = (0..4000).map(|n| format!("impl Api {{ pub fn call{n}(&self) {{}} }}\n"));
        let api = format!("pub struct Api;\n{}", methods.collect::<String>());
        let versions = 0..300;
        let modules = versions
            .clone()
            .map(|n| format!("#[cfg(v{n})]\npub mod v{n};\n#[cfg(v{n})]\npub use v{n}::*;\n"));
        let root = format!("mod api;\n{}", modules.collect::<String>());
        let version = "pub struct Config;\nimpl Config { pub fn load(&self) {} }\npub fn open() {}\n\
                       fn run(c: &crate::Config, api: &crate::api::Api) { crate::open(); c.load(); api.call7(); }";
        let names: Vec<String> = versions.map(|n| format!("src/v{n}.rs")).collect();
        let mut files = vec![("src/lib.rs", &root[..]), ("src/api.rs", &api[..])];
        files.extend(names.iter().map(|name| (&name[..], version)));
        let started = std::time::Instant::now();
        let edges = edges_of(&files);
        assert_eq!(edges.len(), 300);
        assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    }

    /// Another name of a type has its methods.
    #[test]
    fn a_type_alias_stands_for_its_type() {
        let edges = edges_of(&[
            (
                "src/lib.rs",
                "mod store;\npub type Db = store::Store<u8>;\ntype Shared = std::sync::Arc<Db>;\n\
                 fn run(db: &Db) { Db::open(); db.close(); }",
            ),
            (
                "src/store.rs",
                "pub struct Store<T>(T);\nimpl<T> Store<T> {\n pub fn open() {}\n pub fn close(&self) {}\n}\n\
                 pub struct Shelf;\nimpl Shelf {\n pub fn open() {}\n pub fn close(&self) {}\n}",
            ),
        ]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:run → src/store.rs:Store.close exact",
                "src/lib.rs:run → src/store.rs:Store.open exact",
            ]
        );
    }

    /// `mod made;` without its file is a module of the project all the same,
    /// not the crate of that name.
    #[test]
    fn a_module_without_its_file_is_no_crate() {
        let (edges, stats) = rust_calls(&with_store_core(&[(
            "app/src/lib.rs",
            "mod store_core;\nuse store_core::close_store;\nfn run() { store_core::open_store(); close_store(); }",
        )]));
        assert_eq!(of(&edges, "app/"), [""; 0]);
        assert_eq!((stats.unresolved, stats.library), (2, 0));
    }

    /// The fields of two structs of one name, each in a module of its own.
    #[test]
    fn a_field_is_of_the_struct_in_its_module() {
        let edges = edges_of(&[(
            "src/lib.rs",
            "struct A;\nimpl A { fn go(&self) {} }\nstruct B;\nimpl B { fn go(&self) {} }\n\
             mod one {\n pub struct Car { pub part: super::A }\n}\n\
             mod two {\n pub struct Car { pub part: super::B }\n}\n\
             fn first(car: one::Car) { car.part.go(); }\nfn second(car: two::Car) { car.part.go(); }",
        )]);
        assert_eq!(
            edges,
            [
                "src/lib.rs:first → src/lib.rs:A.go exact",
                "src/lib.rs:second → src/lib.rs:B.go exact",
            ]
        );
    }
}
