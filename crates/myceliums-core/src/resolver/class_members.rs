//! Which class a method belongs to, and which methods a class has.
//!
//! Every call on a receiver asks for them, and a repository may have thousands
//! of classes of one name (`class Solution` in each file of a collection of
//! exercises). So both are worked out once, before the calls are resolved.

use std::collections::HashMap;

use myceliums_storage::SymbolKind;

use super::{parent_dir, CallResolver, Def, DefId};

/// The classes of a name, in the order they were registered.
pub(super) type Classes = HashMap<ClassName, Vec<DefId>>;

/// The members of the classes, by what they are looked up with.
#[derive(Default)]
pub(super) struct ClassMembers {
    /// Method or nested definition → its class.
    class_of: HashMap<DefId, DefId>,
    /// Class → name → its members in its own file or directory.
    of_class: HashMap<DefId, HashMap<String, Vec<DefId>>>,
    /// Members in another file than any class of the name, where the directory
    /// has several of these: name → members.
    of_several: HashMap<ClassName, HashMap<String, Vec<DefId>>>,
    /// Name → the methods of that name that traits and interfaces declare.
    of_traits: HashMap<String, Vec<DefId>>,
}

/// The name of a class, and where to look for it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct ClassName {
    family: String,
    name: String,
    place: Place,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Place {
    File(String),
    Directory(String),
    Anywhere,
}

impl CallResolver {
    /// The classes named `name` of a language family at a place.
    fn classes_at(&self, family: &str, name: &str, place: Place) -> &[DefId] {
        let name = ClassName {
            family: family.to_string(),
            name: name.to_string(),
            place,
        };
        self.classes.get(&name).map_or(&[], Vec::as_slice)
    }

    /// Before anything asks for a class by its name.
    pub(super) fn index_classes(&mut self) {
        let mut classes = Classes::new();
        for (id, def) in self.defs.iter().enumerate() {
            if !def.is_class_like() {
                continue;
            }
            for place in [
                Place::File(def.file.clone()),
                Place::Directory(def.dir().to_string()),
                Place::Anywhere,
            ] {
                let name = ClassName {
                    family: def.family.clone(),
                    name: def.name.clone(),
                    place,
                };
                classes.entry(name).or_default().push(id);
            }
        }
        self.classes = classes;
    }

    /// Before anything asks for the members of a class or the class of a member.
    pub(super) fn assign_members(&mut self) {
        let mut members = ClassMembers::default();
        for (id, def) in self.defs.iter().enumerate() {
            let class = match def.family.as_str() {
                "rs" => {
                    let container = def.container.as_deref();
                    container.and_then(|name| self.rust_class_at(&def.file, def.start, name))
                }
                _ => def
                    .class_name()
                    .and_then(|name| self.find_class_of(def, name)),
            };
            members.class_of.extend(class.map(|class| (id, class)));
        }
        // By their names, which the `@overload` signatures do not have.
        for (name, ids) in &self.by_name {
            for &id in ids {
                let def = &self.defs[id];
                let class = members.class_of.get(&id).copied();
                let is_trait = |class: DefId| self.defs[class].kind == SymbolKind::Interface;
                if def.is_function_like() && class.is_some_and(is_trait) {
                    let of_name = members.of_traits.entry(name.clone());
                    of_name.or_default().push(id);
                }
                if !def.is_callable() {
                    continue;
                }
                let is_rust = def.family == "rs";
                let of_class = match (class, def.class_name()) {
                    (Some(class), _) => {
                        let class_def = &self.defs[class];
                        let is_near = class_def.file == def.file || class_def.dir() == def.dir();
                        // Any module can have an `impl` block of a Rust type.
                        if !is_near && !is_rust {
                            continue;
                        }
                        members.of_class.entry(class).or_default()
                    }
                    (None, Some(class)) if !is_rust => {
                        let class = ClassName {
                            family: def.family.clone(),
                            name: class.to_string(),
                            place: Place::Directory(def.dir().to_string()),
                        };
                        if !self.classes.contains_key(&class) {
                            continue;
                        }
                        members.of_several.entry(class).or_default()
                    }
                    (None, _) => continue,
                };
                of_class.entry(name.clone()).or_default().push(id);
            }
        }
        self.members = members;
    }

    /// The class `def` belongs to: the class-like definition named like its
    /// container, in its file, its directory, or anywhere in its language
    /// family when only one has that name.
    fn find_class_of(&self, def: &Def, name: &str) -> Option<DefId> {
        // Several classes of that name in the file (nested): the innermost
        // one around the member.
        let in_file = self.classes_at(&def.family, name, Place::File(def.file.clone()));
        let around = in_file.iter().filter(|&&id| {
            let class = &self.defs[id];
            class.start <= def.start && def.end <= class.end
        });
        let innermost = around.min_by_key(|&&id| self.defs[id].end - self.defs[id].start);
        if let Some(&class) = innermost.or(in_file.first()) {
            return Some(class);
        }
        let in_dir = Place::Directory(def.dir().to_string());
        let in_dir = self.classes_at(&def.family, name, in_dir);
        match (in_dir, self.classes_at(&def.family, name, Place::Anywhere)) {
            ([class], _) | ([], [class]) => Some(*class),
            _ => None,
        }
    }

    /// The type a declaration in `file` names (`impl Trait for Type`): the
    /// class-like definition named `name` in that file, else its directory,
    /// else the only one in its language family.
    pub(super) fn declared_type(&self, file: &str, name: &str) -> Option<DefId> {
        let family = super::language_family(file)?;
        let at = |place| self.classes_at(family, name, place);
        at(Place::File(file.to_string()))
            .first()
            .or_else(|| at(Place::Directory(parent_dir(file).to_string())).first())
            .or(match at(Place::Anywhere) {
                [only] => Some(only),
                _ => None,
            })
            .copied()
    }

    /// The class a method or nested definition belongs to.
    pub(super) fn container_class(&self, member: DefId) -> Option<DefId> {
        self.members.class_of.get(&member).copied()
    }

    /// Methods and nested definitions named `name` declared in `class` — not
    /// in another class of the same name in its directory (Hono's
    /// `hono.ts` and `hono-base.ts` both declare `class Hono`).
    pub(super) fn members_of(&self, class_id: DefId, name: &str) -> Vec<DefId> {
        let class = &self.defs[class_id];
        let several = ClassName {
            family: class.family.clone(),
            name: class.name.clone(),
            place: Place::Directory(class.dir().to_string()),
        };
        let of_class = self.members.of_class.get(&class_id);
        let of_several = self.members.of_several.get(&several);
        let named = |members: &HashMap<String, Vec<DefId>>| members.get(name).cloned();
        let mut found: Vec<DefId> = [of_class, of_several]
            .into_iter()
            .filter_map(|members| named(members?))
            .flatten()
            .collect();
        found.sort_unstable();
        found
    }

    /// Methods named `name` that a trait (or interface) of `family`
    /// declares.
    pub(super) fn trait_methods(&self, family: &str, name: &str) -> Vec<DefId> {
        let named = self.members.of_traits.get(name).into_iter().flatten();
        named
            .copied()
            .filter(|&id| self.defs[id].family == family)
            .collect()
    }
}
