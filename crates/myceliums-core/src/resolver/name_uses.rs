//! Which definitions the code uses without calling them from a function
//! (#220): `LEADS_TO` edges, see [`crate::leads_to`].

use super::imports::Bound;
use super::types::Ty;
use super::{
    package_scope, receiver_steps, CallResolution, CallResolver, Def, DefId, Site, Unlinked,
};
use crate::leads_to::{How, Lead};
use crate::parser::{CallForm, CallReference, ExpressionStep, NameUse};
use myceliums_storage::{Relationship, RelationshipKind, SymbolKind};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What uses a definition.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum User<'a> {
    /// A function, else the class whose body it is in.
    Definition(DefId),
    /// Code outside every definition of a file.
    File(&'a str),
}

/// The headers that the C and C++ files include, directly or through others.
#[derive(Default)]
struct Headers<'a> {
    /// Every file by its name without the directory.
    by_name: HashMap<&'a str, Vec<&'a str>>,
    /// For each file asked about: itself and its headers.
    seen_by: HashMap<&'a str, HashSet<&'a str>>,
}

impl<'a> Headers<'a> {
    fn seen_by(&mut self, resolver: &'a CallResolver, file: &'a str) -> &HashSet<&'a str> {
        if self.by_name.is_empty() {
            for path in resolver.files.keys() {
                let name = path.rsplit('/').next().unwrap_or(path);
                self.by_name.entry(name).or_default().push(path);
            }
        }
        let by_name = &self.by_name;
        self.seen_by.entry(file).or_insert_with(|| {
            let mut seen = HashSet::from([file]);
            let mut queue = vec![file];
            while let Some(file) = queue.pop() {
                let includes = resolver.files.get(file).map(|f| f.imports.as_slice());
                for include in includes.unwrap_or_default() {
                    let path = include.source_module.as_str();
                    let path = path.trim_start_matches("../").trim_start_matches("./");
                    let name = path.rsplit('/').next().unwrap_or(path);
                    let is_meant = |file: &str| {
                        let before = file.strip_suffix(path);
                        before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
                    };
                    for &header in by_name.get(name).into_iter().flatten() {
                        if is_meant(header) && seen.insert(header) {
                            queue.push(header);
                        }
                    }
                }
            }
            seen
        })
    }
}

impl CallResolver {
    /// One edge for each user and definition, with the first line that uses
    /// it. `calls` are the edges of [`resolve_calls`](Self::resolve_calls),
    /// which has to run before: a definition that is also called gets none.
    /// `files` has the uid of every file by its path.
    pub fn resolve_name_uses(
        &self,
        uses: &[NameUse],
        calls: &[Relationship],
        files: &HashMap<&str, &str>,
        repo_id: &str,
    ) -> Vec<Relationship> {
        let called: HashSet<(&str, &str)> = calls
            .iter()
            .map(|call| (call.source_uid.as_str(), call.target_uid.as_str()))
            .collect();
        let mut first: HashMap<(User, DefId), usize> = HashMap::new();
        let mut leads: Vec<(User, DefId, How, u32)> = Vec::new();
        let mut headers = Headers::default();
        for used in uses.iter().chain(&self.outside_symbols) {
            let Some((user, target)) = self.use_of(used) else {
                continue;
            };
            if !self.is_declared_for(&used.name, target, &mut headers) {
                continue;
            }
            let lead = (user, target, used.how, used.line());
            match first.entry((user, target)) {
                Entry::Vacant(new) => {
                    new.insert(leads.len());
                    leads.push(lead);
                }
                Entry::Occupied(known) => {
                    let known = &mut leads[*known.get()];
                    if used.line() < known.3 {
                        *known = lead;
                    }
                }
            }
        }
        let edge = |(user, target, how, line): (User, DefId, How, u32)| {
            let (source_uid, file) = match user {
                User::Definition(id) => (self.defs[id].uid.as_str(), None),
                User::File(path) => (*files.get(path)?, Some(path.to_string())),
            };
            let target_uid = self.defs[target].uid.as_str();
            let is_called = called.contains(&(source_uid, target_uid));
            (!is_called).then(|| Relationship {
                uid: Uuid::new_v4().to_string(),
                source_uid: source_uid.to_string(),
                target_uid: target_uid.to_string(),
                kind: RelationshipKind::LeadsTo,
                repo_id: repo_id.to_string(),
                metadata: Lead { how, line, file }.to_metadata(),
            })
        };
        leads.into_iter().filter_map(edge).collect()
    }

    /// Whether the file of `name` can mean `target`. In C and C++ it can when
    /// it or a header it includes declares it: a variable of a header may
    /// share its name with any function of the repository.
    fn is_declared_for<'a>(
        &'a self,
        name: &'a CallReference,
        target: DefId,
        headers: &mut Headers<'a>,
    ) -> bool {
        let target = &self.defs[target];
        let Some(file) = name.file.as_deref() else {
            return false;
        };
        if target.family != "c" || target.file == file {
            return true;
        }
        let seen = headers.seen_by(self, file);
        self.named(&name.callee_name)
            .any(|id| seen.contains(self.defs[id].file.as_str()))
    }

    /// Who uses which definition; `None` unless exactly one can be meant.
    fn use_of<'a>(&'a self, used: &'a NameUse) -> Option<(User<'a>, DefId)> {
        let name = &used.name;
        self.by_name.get(&name.callee_name)?;
        let file = name.file.as_deref()?;
        // A decorator stands in the scope around the definition that it
        // decorates and that uses it.
        let site = self.site_at(file, name.line)?;
        let user = site.caller.or_else(|| self.class_around(&site));
        let target = self.used(&self.site_at(file, used.line())?, name, used.how, user)?;
        Some((user.map_or(User::File(file), User::Definition), target))
    }

    /// The innermost class whose lines contain the site.
    fn class_around(&self, site: &Site) -> Option<DefId> {
        self.enclosing_classes(site).first().copied()
    }

    /// The definition that `name` stands for at `site`, in the code of `user`.
    fn used(
        &self,
        site: &Site,
        name: &CallReference,
        how: How,
        user: Option<DefId>,
    ) -> Option<DefId> {
        let fits = |def: &Def| match how {
            How::TopLevel => def.is_callable(),
            // Also what a wrapper returned: `const Page = memo(...)`.
            How::Component => {
                def.is_callable() || matches!(def.kind, SymbolKind::Constant | SymbolKind::Variable)
            }
            How::Value | How::Decorator if name.form == CallForm::New => def.is_class_like(),
            // A class's name alone never means its constructor.
            How::Value | How::Decorator => {
                let class = def.container.as_deref().and_then(|c| c.rsplit('.').next());
                def.is_function_like() && class != Some(def.name.as_str())
            }
        };
        let mut found: Vec<DefId> = match self.compiled_targets(site, name) {
            Some(Ok(targets)) => targets.into_iter().map(|(id, _)| id).collect(),
            Some(Err(Unlinked::ThroughVariable)) if how == How::Component => {
                self.definitions(site, name, &fits)
            }
            Some(Err(_)) => return None,
            None if how == How::TopLevel || name.form == CallForm::New => {
                self.called_for_certain(site, name)
            }
            None => self.definitions(site, name, &fits),
        };
        // `this::addAll` in `addAll` means the other overload.
        found.retain(|&id| Some(id) != user);
        match found.as_slice() {
            [one] if fits(&self.defs[*one]) => Some(*one),
            _ => None,
        }
    }

    /// What a call names, unless that is only a guess by the method's name.
    fn called_for_certain(&self, site: &Site, call: &CallReference) -> Vec<DefId> {
        let targets = self.targets(site, call).unwrap_or_default();
        let certain = |&(id, resolution): &(DefId, CallResolution)| match resolution {
            CallResolution::Exact | CallResolution::Import => true,
            CallResolution::Ambiguous => false,
            CallResolution::NameMatch => match call.form {
                CallForm::Bare => true,
                // By name alone, in the languages without call forms: a
                // function has no other owner that could be meant.
                CallForm::Unknown => self.defs[id].container.is_none(),
                _ => false,
            },
        };
        targets
            .iter()
            .filter(|target| certain(target))
            .map(|&(id, _)| id)
            .collect()
    }

    /// The definitions that `name` can stand for as a value, by the scopes.
    fn definitions(
        &self,
        site: &Site,
        name: &CallReference,
        fits: &dyn Fn(&Def) -> bool,
    ) -> Vec<DefId> {
        let word = name.callee_name.as_str();
        let chain = name.chain.as_deref();
        match chain.and_then(|chain| receiver_steps(chain, word)) {
            Some(receiver) => self.member_of(site, receiver, word),
            None => self.in_scope(site, word, fits),
        }
    }

    /// Member `name` of a receiver whose type is known.
    fn member_of(&self, site: &Site, receiver: &[ExpressionStep], name: &str) -> Vec<DefId> {
        // The extractors of the other languages report no types.
        if self.binds_names(site.family) && !site.file.ends_with(".kt") {
            return match self.eval(site, receiver, 0) {
                Ty::Instance(class) | Ty::Class(class) => self.methods_on(class, name, 0),
                Ty::Module(files) => match self.module_member(&files, site.family, name) {
                    Some(bound) => self.bound_definitions(bound),
                    None => Vec::new(),
                },
                _ => Vec::new(),
            };
        }
        let class = match receiver {
            [ExpressionStep::This] => self.enclosing_class(site),
            [ExpressionStep::Ident(class)] => self.class_named(site, class),
            _ => None,
        };
        class.map_or_else(Vec::new, |class| self.methods_on(class, name, 0))
    }

    /// The class `name` in scope, else the only one of that name in the
    /// language family.
    fn class_named(&self, site: &Site, name: &str) -> Option<DefId> {
        let mut classes = self.classes_in_scope(site, name);
        if classes.is_empty() {
            let in_family = |id: &DefId| {
                let def = &self.defs[*id];
                def.family == site.family && def.is_class_like()
            };
            classes = self.named(name).filter(in_family).collect();
        }
        match classes.as_slice() {
            [class] => Some(*class),
            _ => None,
        }
    }

    /// Definitions that the bare name `name` can mean, the nearest scope
    /// first.
    fn in_scope(&self, site: &Site, name: &str, fits: &dyn Fn(&Def) -> bool) -> Vec<DefId> {
        // A parameter or variable of that name hides every definition. (A
        // binding of the whole file is the definition itself.)
        let hidden = self
            .binding(site, name)
            .is_some_and(|(_, _, binding)| binding.scope.1 != u32::MAX);
        if hidden {
            return Vec::new();
        }
        // A method needs its receiver, except where the language has an
        // implicit one or the code is in the class's own body.
        let sees_members = match site.family {
            "csharp" | "rb" | "jvm" => true,
            "python" => site.caller.is_none(),
            _ => false,
        };
        if sees_members {
            for class in self.enclosing_classes(site) {
                let members = self.methods_on(class, name, 0);
                if !members.is_empty() {
                    return members;
                }
            }
        }
        let reachable =
            |def: &Def| fits(def) && (def.kind != SymbolKind::Method || def.enclosing_fn.is_some());
        let local = self.in_file(site, name, reachable);
        if !local.is_empty() {
            return local;
        }
        if let Some(bound) = self.imported(site, name) {
            return self.bound_definitions(bound);
        }
        if package_scope(site.family) {
            return self.in_package(site, name, |def| reachable(def) && def.container.is_none());
        }
        if matches!(site.family, "c" | "php") {
            return self.global_functions(site.family, name);
        }
        Vec::new()
    }

    /// The functions of that name that every file of the family sees: their
    /// definitions, else the prototypes.
    fn global_functions(&self, family: &str, name: &str) -> Vec<DefId> {
        let (prototypes, defined): (Vec<DefId>, Vec<DefId>) = self
            .named(name)
            .filter(|&id| {
                let def = &self.defs[id];
                def.family == family
                    && def.kind == SymbolKind::Function
                    && def.is_top_level()
                    && !def.is_file_local
            })
            .partition(|&id| self.defs[id].is_prototype);
        if defined.is_empty() {
            prototypes
        } else {
            defined
        }
    }

    /// The definitions an import or a module's member is bound to. A value
    /// (`export const Page = memo(...)`) is the constant it is declared as.
    fn bound_definitions(&self, bound: Bound) -> Vec<DefId> {
        match bound {
            Bound::Defs(defs) => defs,
            Bound::Value(file, index) => {
                let binding = self.files.get(&file).and_then(|f| f.bindings.get(index));
                binding.map_or_else(Vec::new, |binding| {
                    self.top_level_in(&[file], &binding.name, |_| true)
                })
            }
            _ => Vec::new(),
        }
    }
}
