//! Receiver typing: what a call's receiver is, from declarations in view.
//!
//! No type inference. A receiver's type is known when the code says it:
//!
//! - `self`, `this`, `super`, Rust's `Self`: the enclosing class (its base);
//! - a class or module name: `Config.load()`, `Validator::new()`,
//!   `config.parse()`;
//! - a constructor or literal: `new Config(...)`, `User(...)`,
//!   `&model.User{...}`, a string;
//! - a parameter, variable or field with a declared type (`repo:
//!   Repository`, `Repository<User> repo`, `repo *store.Repo[*User]`), or
//!   initialised from one of the above (`user = User(...)`);
//! - a call's declared return type (`Config.load(text): Config`, `-> Self`,
//!   `func Load(...) (*Config, error)`).
//!
//! Members are looked up in the class and its base classes (Go: embedded
//! structs). Once a receiver is typed, a member its class does not declare
//! (as a method or a field, here or in a project base class) comes from a
//! library base class or is dynamic: [`Ty::External`], never a match by
//! name. A declared field whose value has no visible type stays
//! [`Ty::Unknown`], as does the result of a project function without a
//! declared return type; only then does the resolver fall back to matching
//! the method name.

use super::imports::Bound;
use super::rust_holders::{first, holder_of, is_deep, tuple_items, type_arguments, Holder};
use super::rust_modules::{path_names, ModuleId, Namespace};
use super::{implicit_this, package_scope, CallResolver, Def, DefId, Site};
use crate::parser::{BindingValue, ExpressionStep, TypeBinding};
use myceliums_storage::SymbolKind;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Memoised base classes and open hierarchies, per (class, depth). Every
/// lookup they make goes deeper, so a memoised answer is the one the
/// lookup would compute again; the resolver clears the memo whenever it
/// re-prepares. Without it Django's library-member calls resolve the same
/// bases tens of thousands of times.
#[derive(Default)]
pub(super) struct BaseMemo {
    kinds: RefCell<HashMap<(DefId, u32), Vec<BaseKind>>>,
    open: RefCell<HashMap<(DefId, u32), bool>>,
}

/// What a declared base class resolves to.
#[derive(Clone, Copy)]
enum BaseKind {
    /// A project class, interface or trait.
    Project(DefId),
    /// Something outside the project.
    Library,
    /// A project name the resolver cannot pin down.
    Unresolved,
}

/// How deep receiver typing follows bindings, return types and base
/// classes.
const MAX_DEPTH: u32 = 8;

/// What an expression is.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ty {
    /// An instance of a project class.
    Instance(DefId),
    /// A project class itself: static members, a constructor call.
    Class(DefId),
    /// A module or package: its files.
    Module(Vec<String>),
    /// Rust: a module or crate; none when the project does not show which.
    RustModules(Vec<ModuleId>),
    /// A project function or method, not yet called.
    Function(DefId),
    /// A value of a type from outside the project (a literal, a library
    /// type, an array).
    External,
    /// Rust: a value of a library's type with others in it (`Option<Store>`,
    /// `Mutex<Store>`), and what those are.
    Holding(Holder, Vec<Ty>),
    /// Rust: `(Name, Store)`.
    Tuple(Vec<Ty>),
    /// Rust: a method that gives this when it is called.
    Giving(Box<Ty>),
    /// Rust: one of several, `#[cfg]` decides which.
    OneOf(Vec<Ty>),
    /// Not known.
    Unknown,
}

/// How many alternatives of a type are followed. With fewer than that a call
/// already has too many targets for an edge.
pub(super) const MAX_ALTERNATIVES: usize = 8;

/// How many traits of a type parameter count.
const MAX_TRAITS: usize = 32;

impl Ty {
    /// One of `types`, of those that the project shows if there are any.
    pub(super) fn one_of(types: impl IntoIterator<Item = Ty>) -> Ty {
        let mut alternatives: Vec<Ty> = Vec::new();
        let mut otherwise = Ty::External;
        for ty in types {
            let types = match ty {
                Ty::OneOf(types) => types,
                Ty::External => continue,
                Ty::Unknown => {
                    otherwise = Ty::Unknown;
                    continue;
                }
                ty => vec![ty],
            };
            for ty in types {
                if alternatives.len() < MAX_ALTERNATIVES && !alternatives.contains(&ty) {
                    alternatives.push(ty);
                }
            }
        }
        match alternatives.len() {
            0 => otherwise,
            1 => alternatives.remove(0),
            _ => Ty::OneOf(alternatives),
        }
    }

    /// Whether nothing in it is of the project.
    pub(super) fn is_library(&self) -> bool {
        match self {
            Ty::External => true,
            Ty::Holding(_, types) | Ty::Tuple(types) => types.iter().all(Ty::is_library),
            _ => false,
        }
    }

    /// The type `T` for an `x: T` that this is.
    pub(super) fn class(self) -> Ty {
        match self {
            Ty::Instance(class) => Ty::Class(class),
            Ty::OneOf(types) => Ty::one_of(types.into_iter().map(Ty::class)),
            ty => ty,
        }
    }

    /// What `x: T` is, for the type `T` that this is.
    fn instance(self) -> Ty {
        match self {
            Ty::Class(class) => Ty::Instance(class),
            Ty::OneOf(types) => Ty::one_of(types.into_iter().map(Ty::instance)),
            Ty::External => Ty::External,
            _ => Ty::Unknown,
        }
    }
}

impl CallResolver {
    /// The type of a chain of steps evaluated at `site`.
    pub(super) fn eval(&self, site: &Site, steps: &[ExpressionStep], depth: u32) -> Ty {
        if depth > MAX_DEPTH {
            return Ty::Unknown;
        }
        let Some((first, mut rest)) = steps.split_first() else {
            return Ty::Unknown;
        };
        // Python's `super()` is the base-class instance, not a call result.
        if *first == ExpressionStep::Super {
            rest = rest.strip_prefix(&[ExpressionStep::Call]).unwrap_or(rest);
        }
        let ty = match first {
            ExpressionStep::This => self.self_ty(site, depth),
            // A class with no project base class inherits from a library
            // class (or the language's root object).
            ExpressionStep::Super => match self.enclosing_class(site) {
                Some(class) => match self.bases(class, depth).first() {
                    Some(&base) => Ty::Instance(base),
                    None => Ty::External,
                },
                None => Ty::Unknown,
            },
            ExpressionStep::New(name) => self.type_ty(site, name, depth + 1),
            ExpressionStep::Literal => Ty::External,
            ExpressionStep::Ident(name) => {
                let called = rest.first() == Some(&ExpressionStep::Call);
                self.ident_ty(site, name, called, depth + 1)
            }
            ExpressionStep::Path(path) => {
                let (ty, members) = self.rust_path_ty(site, path, depth + 1);
                if !members.is_empty() {
                    let members = members.iter().cloned().map(ExpressionStep::Field);
                    let steps: Vec<_> = members.chain(rest.iter().cloned()).collect();
                    return self.follow(site, ty, &steps, depth);
                }
                ty
            }
            ExpressionStep::Field(_)
            | ExpressionStep::Call
            | ExpressionStep::Index
            | ExpressionStep::Try
            | ExpressionStep::Part { .. }
            | ExpressionStep::Item => Ty::Unknown,
        };
        self.follow(site, ty, rest, depth)
    }

    /// The type of a value of type `ty` after further steps.
    fn follow(&self, site: &Site, ty: Ty, rest: &[ExpressionStep], depth: u32) -> Ty {
        let mut ty = ty;
        let methods_apart = site.family == "rs" || super::separate_method_namespace(site.file);
        for (i, step) in rest.iter().enumerate() {
            // `x.name()` in Java and Rust is a method even where x has a field
            // `name`.
            let method = methods_apart && rest.get(i + 1) == Some(&ExpressionStep::Call);
            ty = self.after(site, ty, step, method, depth);
            if ty == Ty::Unknown {
                break;
            }
        }
        ty
    }

    /// The type of a value of type `ty` after one further step. `method`: the
    /// step names a method.
    fn after(&self, site: &Site, ty: Ty, step: &ExpressionStep, method: bool, depth: u32) -> Ty {
        match (ty, step) {
            (Ty::OneOf(types), _) => {
                let after = |ty| self.after(site, ty, step, method, depth);
                Ty::one_of(types.into_iter().map(after))
            }
            (Ty::Unknown, _) => Ty::Unknown,
            (Ty::Holding(holder, held), _) => match holder.after(&held, step, method) {
                Some(ty) => ty,
                // A guard is used like what it guards.
                None => self.after(site, first(&held), step, method, depth),
            },
            // It says nothing of what is in it.
            (ty, ExpressionStep::Try) => ty,
            (Ty::Instance(class) | Ty::Class(class), ExpressionStep::Part { variant, field })
                if variant.is_some() =>
            {
                self.part_of(site, class, variant.as_deref(), field, depth)
            }
            (
                Ty::Tuple(types),
                ExpressionStep::Field(field) | ExpressionStep::Part { field, .. },
            ) => {
                let position = field.parse::<usize>().ok();
                let ty = position.and_then(|position| types.get(position));
                ty.cloned().unwrap_or(Ty::Unknown)
            }
            // Of a library's value it is not known what comes out.
            (_, ExpressionStep::Part { .. } | ExpressionStep::Item) => Ty::Unknown,
            (Ty::External, _) => Ty::External,
            (Ty::Giving(ty), ExpressionStep::Call) => *ty,
            (Ty::Giving(_) | Ty::Tuple(_), _) => Ty::Unknown,
            // The copy of a value is what the value is, like a call of its class.
            (Ty::Instance(class), ExpressionStep::Field(name))
                if method && self.is_copied_by(class, name) =>
            {
                Ty::Class(class)
            }
            (Ty::Instance(class), ExpressionStep::Field(name)) if method => {
                self.member_value(class, name, depth + 1)
            }
            (Ty::Instance(class), ExpressionStep::Field(name)) => {
                match self.field_at(site, class, name, depth + 1) {
                    Some(ty) => ty,
                    None => self.member_value(class, name, depth + 1),
                }
            }
            (Ty::Class(class), ExpressionStep::Field(name)) => {
                match self.members_of(class, name).as_slice() {
                    [member] if self.defs[*member].is_class_like() => Ty::Class(*member),
                    // `Shape::Circle(1)`, `Shape::default()`
                    [] if method && self.has_variant(class, name) => Ty::Class(class),
                    [] if method && self.is_derived_default(class, name) => Ty::Class(class),
                    [] if method => self.member_value(class, name, depth + 1),
                    [] => self
                        .field_at(site, class, name, depth + 1)
                        .unwrap_or_else(|| self.member_value(class, name, depth + 1)),
                    members => self.method_value(members),
                }
            }
            (Ty::Module(files), ExpressionStep::Field(name)) => {
                match self.module_member(&files, site.family, name) {
                    Some(bound) => self.bound_ty(bound, depth + 1),
                    // The project module declares no such name.
                    None => Ty::External,
                }
            }
            (Ty::RustModules(from), ExpressionStep::Field(name)) => {
                let member = self.rust_module_member(site, &from, name, Namespace::Value);
                // Nothing visible has the name: still no library's.
                let missing = Ty::RustModules(Vec::new());
                member.map_or(missing, |member| self.bound_ty(member, depth + 1))
            }
            (Ty::RustModules(_), _) => Ty::Unknown,
            (Ty::Class(class), ExpressionStep::Call) => Ty::Instance(class),
            // `impl Index<Id> for Arena`
            (Ty::Instance(_), ExpressionStep::Index) if site.family == "rs" => Ty::Unknown,
            (Ty::Function(function), ExpressionStep::Call) => self.return_ty(function, depth + 1),
            // Calling an instance, indexing a typed value, a member of a
            // function: whatever it is, it is not a project type.
            _ => Ty::External,
        }
    }

    /// Member `name` of `class` as a value: its method; unknown when the
    /// class does not declare it but may get it from a project base the
    /// resolver cannot see; else a library member.
    fn member_value(&self, class: DefId, name: &str, depth: u32) -> Ty {
        let methods = self.methods_on(class, name, depth);
        if methods.is_empty() && self.member_may_be_project(class, name, depth) {
            return Ty::Unknown;
        }
        self.method_value(&methods)
    }

    /// A method used as a value (about to be called): the method, or for
    /// several overloads one whose return type they all share. None at all:
    /// the member comes from a library base class.
    fn method_value(&self, methods: &[DefId]) -> Ty {
        match methods {
            [] => Ty::External,
            [first, rest @ ..] => {
                let returns = |id: &DefId| self.defs[*id].return_type.as_deref();
                if rest.iter().all(|m| returns(m) == returns(first)) {
                    Ty::Function(*first)
                } else {
                    Ty::External
                }
            }
        }
    }

    /// What an import or module member binds, as a type.
    fn bound_ty(&self, bound: Bound, depth: u32) -> Ty {
        match bound {
            Bound::Defs(defs) => match defs.as_slice() {
                [def] => self.def_ty(*def, depth),
                defs => self.one_of_defs(defs, depth),
            },
            Bound::Module(files) => Ty::Module(files),
            Bound::RustModules(modules) => Ty::RustModules(modules),
            // `Circle(1)` makes a `Shape`.
            Bound::Variant(of) => Ty::Class(of),
            Bound::Value(file, index) => match self.files.get(&file) {
                Some(context) => self.binding_ty(&file, index, &context.bindings[index], depth),
                None => Ty::Unknown,
            },
            Bound::Unknown => Ty::Unknown,
            Bound::External => Ty::External,
        }
    }

    /// Whether `x.name()` for an `x` of the Rust type `class` is a copy of it.
    fn is_copied_by(&self, class: DefId, name: &str) -> bool {
        matches!(name, "clone" | "to_owned")
            && self.defs[class].family == "rs"
            && self.methods_on(class, name, 0).is_empty()
    }

    /// Whether `X::name()` for the Rust type `X` is what `#[derive(Default)]`
    /// writes: no function of the source.
    fn is_derived_default(&self, class: DefId, name: &str) -> bool {
        name == "default"
            && self.defs[class].family == "rs"
            && self.methods_on(class, name, 0).is_empty()
    }

    /// Whether the Rust enum `class` has the variant `name`.
    pub(super) fn has_variant(&self, class: DefId, name: &str) -> bool {
        self.defs[class].kind == SymbolKind::Enum && self.rust_fields(class, name).next().is_some()
    }

    /// The fields or variants `name` of the Rust type `class`, as bindings of
    /// its file: several where `#[cfg]` decides.
    fn rust_fields<'a>(
        &'a self,
        class: DefId,
        name: &'a str,
    ) -> impl Iterator<Item = (usize, &'a TypeBinding)> + 'a {
        let def = &self.defs[class];
        let context = self.files.get(&def.file).filter(|_| def.family == "rs");
        let named = context.into_iter().flat_map(move |context| {
            let named = context.bindings_of(name).iter();
            named.map(|&index| (index, &context.bindings[index]))
        });
        named.filter(move |(_, binding)| {
            binding.owner.as_deref() == Some(def.name.as_str())
                && binding.scope == (def.start, def.end)
        })
    }

    /// One of the definitions `defs` used as a value: in Rust, the alternatives
    /// of one name.
    pub(super) fn one_of_defs(&self, defs: &[DefId], depth: u32) -> Ty {
        if defs.iter().any(|&def| self.defs[def].family != "rs") {
            return Ty::Unknown;
        }
        let defs = defs.iter().take(MAX_ALTERNATIVES);
        Ty::one_of(defs.map(|&def| self.def_ty(def, depth)))
    }

    /// A definition used as a value: a class, a function, or a module-level
    /// variable or constant with the type its declaration gives.
    pub(super) fn def_ty(&self, def: DefId, depth: u32) -> Ty {
        let d = &self.defs[def];
        if d.is_class_like() {
            return Ty::Class(def);
        }
        if d.is_function_like() {
            return Ty::Function(def);
        }
        if let Some(aliased) = &d.rust.aliased {
            let site = self.site_at(&d.file, d.start);
            return match site.map(|site| self.type_ty(&site, aliased, depth + 1)) {
                Some(Ty::Instance(class)) => Ty::Class(class),
                _ => Ty::Unknown,
            };
        }
        match self.module_value(&d.file, &d.name) {
            Some(index) => self.bound_ty(Bound::Value(d.file.clone(), index), depth),
            None => Ty::Unknown,
        }
    }

    /// What a name is at `site`: a binding (which shadows everything else),
    /// a field or method of the enclosing class (Java), a class, an import, a
    /// function in scope. In a language whose bindings are extracted, a name
    /// none of these knows is a global or built-in: [`Ty::External`].
    ///
    /// `called`: the name is called (`name()`). In Java a call never reaches
    /// a variable or field, only a method.
    fn ident_ty(&self, site: &Site, name: &str, called: bool, depth: u32) -> Ty {
        if name == "Self" {
            return self.enclosing_class(site).map_or(Ty::Unknown, Ty::Class);
        }
        let values = !(called && super::separate_method_namespace(site.file));
        if let Some((file, index, binding)) = self.binding(site, name).filter(|_| values) {
            return self.binding_ty(file, index, binding, depth);
        }
        if site.family == "rs" {
            let found = self.rust_in_scope(site, name, Namespace::Value);
            return found.map_or(Ty::External, |bound| self.bound_ty(bound, depth));
        }
        if implicit_this(site.family) {
            for class in self.enclosing_classes(site).into_iter().filter(|_| values) {
                if let Some(ty) = self.field_ty(class, name, depth) {
                    return ty;
                }
            }
            let members: Vec<DefId> = self
                .enclosing_members(site, name, depth)
                .into_iter()
                .filter(|&id| self.defs[id].is_function_like())
                .collect();
            if let [member] = members.as_slice() {
                return Ty::Function(*member);
            }
        }
        match self.classes_in_scope(site, name).as_slice() {
            [class] => return Ty::Class(*class),
            [] => {}
            _ => return Ty::Unknown,
        }
        if let Some(bound) = self.imported(site, name) {
            return self.bound_ty(bound, depth);
        }
        let mut functions = self.in_file(site, name, Def::is_function_like);
        if functions.is_empty() && package_scope(site.family) {
            functions = self.in_package(site, name, |d| {
                d.is_function_like() && d.container.is_none()
            });
        }
        match functions.as_slice() {
            [function] => return Ty::Function(*function),
            [] => {}
            _ => return Ty::Unknown,
        }
        // A module-level variable or constant (a Rust `static`, a Go package
        // variable in another file): the type its declaration gives, if any.
        let is_value = |d: &Def| matches!(d.kind, SymbolKind::Variable | SymbolKind::Constant);
        let mut values = self.in_file(site, name, is_value);
        if values.is_empty() && package_scope(site.family) {
            values = self.in_package(site, name, is_value);
        }
        match values.as_slice() {
            [value] => self.def_ty(*value, depth),
            [_, ..] => Ty::Unknown,
            [] if self.binds_names(site.family) => Ty::External,
            [] => Ty::Unknown,
        }
    }

    /// Families whose extractor reports parameters and locals: a name
    /// bound nowhere is a global or a built-in.
    pub(super) fn binds_names(&self, family: &str) -> bool {
        matches!(family, "python" | "js" | "go" | "rs" | "jvm")
    }

    /// The binding of `name` visible at `site` (a parameter or variable):
    /// the most recently declared one whose scope contains the line. An
    /// export alias binds nothing inside its module.
    pub(super) fn binding<'a>(
        &'a self,
        site: &Site<'a>,
        name: &str,
    ) -> Option<(&'a str, usize, &'a TypeBinding)> {
        let context = site.context?;
        // For the value of a `let` those that follow it in the line do not exist.
        let is_later = |i: usize, b: &TypeBinding| {
            let is_after = site.exclude.is_some_and(|own| i > own);
            is_after && site.family == "rs" && b.scope.0 == site.line
        };
        let named = context.bindings_of(name);
        let begun = named.partition_point(|&i| context.bindings[i].scope.0 <= site.line);
        let last_first = named[..begun].iter().rev();
        last_first
            .map(|&i| (i, &context.bindings[i]))
            .find(|&(i, b)| {
                b.owner.is_none()
                    && !matches!(b.value, BindingValue::Export(_))
                    && site.line <= b.scope.1
                    && Some(i) != site.exclude
                    && !is_later(i, b)
                    && !self
                        .rust
                        .is_of_another_module(site.file, site.line, b.scope)
            })
            .map(|(i, b)| (site.file, i, b))
    }

    /// The type a binding declares or is initialised to, evaluated where it
    /// is declared.
    fn binding_ty(&self, file: &str, index: usize, binding: &TypeBinding, depth: u32) -> Ty {
        if depth > MAX_DEPTH {
            return Ty::Unknown;
        }
        let Some(mut site) = self.site_at(file, binding.scope.0) else {
            return Ty::Unknown;
        };
        site.exclude = Some(index);
        match &binding.value {
            BindingValue::Type(ty) => self.type_ty(&site, ty, depth + 1),
            BindingValue::Expr(steps) => self.eval(&site, steps, depth + 1),
            BindingValue::Unknown | BindingValue::TypeParameter(_) => Ty::Unknown,
            BindingValue::Export(name) => {
                self.eval(&site, &[ExpressionStep::Ident(name.clone())], depth + 1)
            }
        }
    }

    /// The type of field `name` of `class` for code at `site`.
    fn field_at(&self, site: &Site, class: DefId, name: &str, depth: u32) -> Option<Ty> {
        let def = &self.defs[class];
        if def.family != "rs" {
            return self.field_ty(class, name, depth);
        }
        if depth > MAX_DEPTH {
            return None;
        }
        let fields = self.rust_fields(class, name).take(MAX_ALTERNATIVES);
        let types: Vec<Ty> = fields
            .map(|(index, field)| {
                let ty = self.binding_ty(&def.file, index, field, depth + 1);
                let Some(parameter) = self.parameter_of(class, field) else {
                    return ty;
                };
                // The `impl<S: Store>` that asks may know more of `S` than the
                // struct. In `impl Server<Disk>` it is what stands there.
                let asked = self.parameter_ty(site, &parameter, depth);
                asked.map_or(Ty::Unknown, |asked| Ty::one_of([ty, asked]))
            })
            .collect();
        (!types.is_empty()).then(|| Ty::one_of(types))
    }

    /// The type parameter of the Rust type `class` that its `field` is of:
    /// `store: S`, `store: Arc<S>`.
    fn parameter_of(&self, class: DefId, field: &TypeBinding) -> Option<String> {
        let BindingValue::Type(declared) = &field.value else {
            return None;
        };
        let parameter = type_name("rs", pointee(declared).unwrap_or(declared))?;
        let def = &self.defs[class];
        let declaring = self.site_at(&def.file, def.start)?;
        self.is_type_parameter(&declaring, &parameter)
            .then_some(parameter)
    }

    /// The type of field `name` of `class` or of one of its bases;
    /// `Some(Unknown)` when it is declared or assigned without a visible
    /// type, `None` when no project class in the hierarchy has it.
    ///
    /// Fields live in the class's file or, for Go, in another file of its
    /// directory; those are taken from the path index in
    /// sorted order, so the lookup is deterministic and does not scan every
    /// file.
    fn field_ty(&self, class: DefId, name: &str, depth: u32) -> Option<Ty> {
        if depth > MAX_DEPTH {
            return None;
        }
        let def = &self.defs[class];
        let siblings = self.index.files_in(def.dir(), &def.family);
        let is_field = |binding: &TypeBinding| binding.owner.as_deref() == Some(def.name.as_str());
        let files = std::iter::once(def.file.as_str()).chain(
            siblings
                .iter()
                .map(String::as_str)
                .filter(|f| *f != def.file),
        );
        let mut untyped = false;
        for file in files {
            let Some(context) = self.files.get(file) else {
                continue;
            };
            let fields = context.bindings_of(name).iter().copied();
            let last = fields.filter(|&index| is_field(&context.bindings[index]));
            if let Some(index) = last.max() {
                // A field assigned from an unknown value may still be
                // declared with a type elsewhere: keep looking.
                match self.binding_ty(file, index, &context.bindings[index], depth + 1) {
                    Ty::Unknown => untyped = true,
                    ty => return Some(ty),
                }
            }
        }
        self.bases(class, depth)
            .into_iter()
            .find_map(|base| self.field_ty(base, name, depth + 1))
            .or(untyped.then_some(Ty::Unknown))
    }

    /// What calling `function` returns, from its declared return type.
    fn return_ty(&self, function: DefId, depth: u32) -> Ty {
        let def = &self.defs[function];
        let Some(declared) = def.return_type.as_deref() else {
            return Ty::Unknown;
        };
        let Some(site) = self.site_at(&def.file, def.start) else {
            return Ty::Unknown;
        };
        // `-> Self` in an impl, `-> &Self`
        if type_name(&def.family, declared).as_deref() == Some("Self") {
            return self
                .container_class(function)
                .map_or(Ty::Unknown, Ty::Instance);
        }
        self.type_ty(&site, declared, depth)
    }

    /// A value of the Rust type or trait `name` (`store::Repo`).
    fn rust_named_ty(&self, site: &Site, name: &str, depth: u32) -> Ty {
        let steps = [ExpressionStep::Path(path_names(name))];
        self.eval(site, &steps, depth).instance()
    }

    /// The traits of the type parameter `name` at `site`, by its `<S: Store>`
    /// and by `where`; `None` where no type parameter has the name.
    fn traits_of<'a>(&self, site: &Site<'a>, name: &str) -> Option<Vec<&'a str>> {
        let declared = site.context?.type_parameters.get(name)?.iter();
        let here = declared.filter(|p| p.scope.0 <= site.line && site.line <= p.scope.1);
        let traits = here.map(|parameter| match &parameter.value {
            BindingValue::TypeParameter(traits) => traits_in(traits),
            _ => Vec::new(),
        });
        let traits: Vec<&str> = traits.flatten().collect();
        (!traits.is_empty()).then_some(traits)
    }

    /// What is known of a value whose type is the type parameter `name`: that it
    /// has the methods of its traits. `None` where no parameter has the name.
    pub(super) fn parameter_ty(&self, site: &Site, name: &str, depth: u32) -> Option<Ty> {
        let traits = self.traits_of(site, name)?.into_iter().take(MAX_TRAITS);
        // `?Sized` and `'static` say nothing about methods.
        let traits: Vec<&str> = traits
            .filter(|one| one.starts_with(|c: char| c.is_alphabetic() || c == ':'))
            .collect();
        if traits.is_empty() || depth > MAX_DEPTH {
            return Some(Ty::Unknown);
        }
        Some(Ty::one_of(traits.into_iter().map(|one| {
            match type_name("rs", one) {
                // No type parameter is a trait, so this ends.
                Some(name) if !self.is_type_parameter(site, &name) => {
                    self.rust_named_ty(site, &name, depth + 1)
                }
                _ => Ty::External,
            }
        })))
    }

    pub(super) fn is_type_parameter(&self, site: &Site, name: &str) -> bool {
        self.traits_of(site, name).is_some()
    }

    /// The instance type a type annotation names, resolved at `site`.
    pub(super) fn type_ty(&self, site: &Site, declared: &str, depth: u32) -> Ty {
        if depth > MAX_DEPTH {
            return Ty::Unknown;
        }
        let Some(name) = type_name(site.family, declared) else {
            if site.family != "rs" {
                return Ty::External;
            }
            if is_deep(declared) {
                return Ty::Unknown;
            }
            if let Some(types) = tuple_items(declared) {
                let types = types.into_iter().map(|one| self.type_ty(site, one, depth));
                return Ty::Tuple(types.collect());
            }
            // `[Store]`
            return self.holding_ty(site, declared, Ty::External, depth);
        };
        if name == "Self" {
            return self.self_ty(site, depth + 1);
        }
        if site.family == "rs" {
            // What follows goes into the type, however deep it is.
            if is_deep(declared) {
                return Ty::Unknown;
            }
            // `impl Read + Store` has the methods of both.
            if let traits @ [_, _, ..] = &traits_in(declared)[..] {
                let traits = traits.iter().map(|one| self.type_ty(site, one, depth + 1));
                return Ty::one_of(traits);
            }
            if let Some(ty) = self.parameter_ty(site, &name, depth + 1) {
                return ty;
            }
            let ty = match self.rust_named_ty(site, &name, depth + 1) {
                // `Self::Item`, `S::Error`: what an `impl` says it is.
                Ty::External if self.is_associated_type(site, &name) => Ty::Unknown,
                ty => ty,
            };
            return match pointee(declared).filter(|_| ty == Ty::External) {
                Some(pointee) => self.type_ty(site, pointee, depth),
                None => self.holding_ty(site, declared, ty, depth),
            };
        }
        let segments: Vec<&str> = name
            .split("::")
            .flat_map(|s| s.split('.'))
            .filter(|s| !s.is_empty())
            .collect();
        let steps: Vec<ExpressionStep> = segments
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if i == 0 {
                    ExpressionStep::Ident(s.to_string())
                } else {
                    ExpressionStep::Field(s.to_string())
                }
            })
            .collect();
        let ty = if segments.len() == 1 {
            match self.classes_in_scope(site, segments[0]).as_slice() {
                [class] => Ty::Class(*class),
                [] => match self.imported(site, segments[0]) {
                    Some(Bound::Defs(defs)) => match defs.as_slice() {
                        [def] if self.defs[*def].is_class_like() => Ty::Class(*def),
                        _ => Ty::Unknown,
                    },
                    Some(Bound::External) => Ty::External,
                    // A module-level alias of a class (`Base = Model`,
                    // `export { Hono as HonoBase }`).
                    Some(value @ Bound::Value(..)) => match self.bound_ty(value, depth + 1) {
                        Ty::Class(class) => Ty::Class(class),
                        _ => Ty::Unknown,
                    },
                    Some(_) => Ty::Unknown,
                    None if self.binds_names(site.family) => Ty::External,
                    None => Ty::Unknown,
                },
                _ => Ty::Unknown,
            }
        } else {
            self.eval(site, &steps, depth + 1)
        };
        ty.instance()
    }

    /// The Rust type `declared`, whose name means `named`, with what it holds.
    fn holding_ty(&self, site: &Site, declared: &str, named: Ty, depth: u32) -> Ty {
        let Some((holder, held)) = holder_of(declared) else {
            return named;
        };
        // `type Result<T> = std::result::Result<T, Error>` is one as well.
        let is_alias = named == Ty::Unknown && holder == Holder::Choice;
        if named != Ty::External && !is_alias {
            return named;
        }
        let held = held.into_iter().map(|one| match one {
            "_" => Ty::Unknown,
            one => self.type_ty(site, one, depth),
        });
        let ty = Ty::Holding(holder, held.collect());
        if holder == Holder::Other && ty.is_library() {
            return named;
        }
        ty
    }

    /// Whether the Rust type `name` is one of `Self` or of a type parameter.
    fn is_associated_type(&self, site: &Site, name: &str) -> bool {
        let of = name.split_once("::").map(|(of, _)| of);
        of.is_some_and(|of| of == "Self" || self.is_type_parameter(site, of))
    }

    /// What a pattern takes out of a value of the Rust type `class`: a field of
    /// the struct or of the variant that it names.
    fn part_of(
        &self,
        site: &Site,
        class: DefId,
        variant: Option<&str>,
        field: &str,
        depth: u32,
    ) -> Ty {
        let of_variant = variant.map(|variant| format!("{variant}.{field}"));
        of_variant
            .and_then(|name| self.field_at(site, class, &name, depth + 1))
            .or_else(|| self.field_at(site, class, field, depth + 1))
            .unwrap_or(Ty::Unknown)
    }

    /// The class whose method or body the site is in.
    pub(super) fn enclosing_class(&self, site: &Site) -> Option<DefId> {
        if let Some(class) = site.caller.and_then(|caller| self.container_class(caller)) {
            return Some(class);
        }
        self.enclosing_classes(site).first().copied()
    }

    /// `self` at `site`: a value of the enclosing class. In Rust's
    /// `impl<S: Store> Save for S` it is one with the methods of `Store`.
    pub(super) fn self_ty(&self, site: &Site, depth: u32) -> Ty {
        if let Some(class) = self.enclosing_class(site) {
            return Ty::Instance(class);
        }
        let of_impl = site.caller.filter(|_| site.family == "rs");
        let of_impl = of_impl.and_then(|caller| self.defs[caller].container.as_deref());
        let parameter = of_impl.and_then(|declared| type_name("rs", declared));
        parameter
            .and_then(|parameter| self.parameter_ty(site, &parameter, depth))
            .unwrap_or(Ty::Unknown)
    }

    /// The base classes of `class` that are project classes (Go: embedded
    /// structs; Java: also implemented interfaces; Rust: implemented traits),
    /// each resolved where it is declared.
    pub(super) fn bases(&self, class: DefId, depth: u32) -> Vec<DefId> {
        self.base_kinds(class, depth)
            .into_iter()
            .filter_map(|kind| match kind {
                BaseKind::Project(base) => Some(base),
                _ => None,
            })
            .collect()
    }

    /// What each declared base of `class` is.
    fn base_kinds(&self, class: DefId, depth: u32) -> Vec<BaseKind> {
        if depth > MAX_DEPTH {
            return Vec::new();
        }
        if let Some(kinds) = self.base_memo.kinds.borrow().get(&(class, depth)) {
            return kinds.clone();
        }
        let def = &self.defs[class];
        let kinds: Vec<BaseKind> = def
            .bases
            .iter()
            .map(|base| {
                let (file, line) = match &base.at {
                    Some((file, line)) => (file.as_str(), *line),
                    None => (def.file.as_str(), def.start),
                };
                match self.site_at(file, line) {
                    Some(site) => self.base_kind(&site, &base.text, class, depth),
                    None => BaseKind::Unresolved,
                }
            })
            .collect();
        self.base_memo
            .kinds
            .borrow_mut()
            .insert((class, depth), kinds.clone());
        kinds
    }

    /// A base resolves to a project class, to something outside the
    /// project (imported from a library, or a built-in / prelude name bound
    /// nowhere: `Exception`, `Iterator`), or to neither: a project name the
    /// resolver cannot pin down (a module-level value, a name a project
    /// module exports invisibly, an ambiguous class name, a base computed by a
    /// call).
    fn base_kind(&self, site: &Site, text: &str, class: DefId, depth: u32) -> BaseKind {
        if text.contains('(') {
            return BaseKind::Unresolved;
        }
        match self.type_ty(site, text, depth + 1) {
            Ty::Instance(base) if base != class => return BaseKind::Project(base),
            Ty::Instance(_) => return BaseKind::Library,
            Ty::External if site.family == "rs" => return BaseKind::Library,
            _ if site.family == "rs" => return BaseKind::Unresolved,
            _ => {}
        }
        let Some(name) = type_name(site.family, text) else {
            return BaseKind::Library;
        };
        let Some(first) = name
            .split("::")
            .flat_map(|s| s.split('.'))
            .find(|s| !s.is_empty())
        else {
            return BaseKind::Unresolved;
        };
        if self.binding(site, first).is_some() || self.classes_in_scope(site, first).len() > 1 {
            return BaseKind::Unresolved;
        }
        match self.imported(site, first) {
            Some(Bound::External) | None => BaseKind::Library,
            Some(_) => BaseKind::Unresolved,
        }
    }

    /// Whether a member `name` that `class` and its project bases do not
    /// declare may still be a project method: when a base in the hierarchy
    /// is unresolved, or (Rust) a project trait declares a method of that
    /// name — the type may implement it where the resolver did not look.
    fn member_may_be_project(&self, class: DefId, name: &str, depth: u32) -> bool {
        self.open_hierarchy(class, depth)
            || (self.defs[class].family == "rs" && !self.trait_methods("rs", name).is_empty())
    }

    /// Whether `class` or one of its project bases has an unresolved base.
    pub(super) fn open_hierarchy_of(&self, class: DefId) -> bool {
        self.open_hierarchy(class, 0)
    }

    fn open_hierarchy(&self, class: DefId, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        if let Some(&open) = self.base_memo.open.borrow().get(&(class, depth)) {
            return open;
        }
        let open = self
            .base_kinds(class, depth)
            .into_iter()
            .any(|kind| match kind {
                BaseKind::Unresolved => true,
                BaseKind::Project(base) => self.open_hierarchy(base, depth + 1),
                BaseKind::Library => false,
            });
        self.base_memo
            .open
            .borrow_mut()
            .insert((class, depth), open);
        open
    }

    /// Methods (and nested classes) named `name` of `class`, else of its
    /// nearest base classes that have one.
    pub(super) fn methods_on(&self, class: DefId, name: &str, depth: u32) -> Vec<DefId> {
        if depth > MAX_DEPTH {
            return Vec::new();
        }
        let own = self.members_of(class, name);
        if !own.is_empty() {
            return own;
        }
        let bases = self.bases(class, depth).into_iter();
        let mut of_bases = bases.map(|base| self.methods_on(base, name, depth + 1));
        if self.defs[class].family != "rs" {
            return of_bases.find(|found| !found.is_empty()).unwrap_or_default();
        }
        // Rust: whichever of its traits is in scope.
        let mut found: Vec<DefId> = of_bases.flatten().collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Writes down which function is the innermost one in the lines of a file.
    pub(super) fn index_function_lines(&mut self) {
        let mut function_lines = HashMap::new();
        for (file, ids) in &self.by_file {
            let functions = ids.iter().copied().enumerate();
            let functions = functions.filter(|&(_, id)| self.defs[id].is_function_like());
            // Line → the functions that start (`true`) and end there.
            let mut changes: BTreeMap<u32, Vec<(bool, BySize)>> = BTreeMap::new();
            for (place, id) in functions {
                let def = &self.defs[id];
                let function = (def.end.saturating_sub(def.start), place, id);
                changes.entry(def.start).or_default().push((true, function));
                let after = changes.entry(def.end.max(def.start).saturating_add(1));
                after.or_default().push((false, function));
            }
            let mut open: BTreeSet<BySize> = BTreeSet::new();
            let mut lines: Vec<(u32, Option<DefId>)> = Vec::new();
            for (line, functions) in changes {
                for (starts, function) in functions {
                    match starts {
                        true => open.insert(function),
                        false => open.remove(&function),
                    };
                }
                lines.push((line, open.first().map(|&(_, _, id)| id)));
            }
            function_lines.insert(file.clone(), lines);
        }
        self.function_lines = function_lines;
    }

    /// The innermost function around `line` of `file`.
    fn function_at(&self, file: &str, line: u32) -> Option<DefId> {
        let lines = self.function_lines.get(file)?;
        let before = lines.partition_point(|&(first, _)| first <= line);
        lines[..before].last()?.1
    }

    /// A site at `file:line`, for evaluating a declaration made there.
    pub(super) fn site_at<'a>(&'a self, file: &'a str, line: u32) -> Option<Site<'a>> {
        let family = super::language_family(file)?;
        Some(Site {
            file,
            family,
            line,
            caller: self.function_at(file, line),
            context: self.files.get(file),
            exclude: None,
        })
    }
}

/// A function by its lines and its place in the file: of all that are open in a
/// line the least is the innermost one, of equal ones the first.
type BySize = (u32, usize, DefId);

/// `dyn Sink + Send` for `&(dyn Sink + Send)`, which is no tuple.
fn trait_object(declared: &str) -> &str {
    let text = declared.trim();
    let is_reference = |before: &str| {
        before.is_empty() || before.starts_with('&') && !before.contains(['<', '(', ','])
    };
    let inner = text
        .split_once("(dyn ")
        .or_else(|| text.split_once("(impl "));
    match inner {
        Some((before, _)) if is_reference(before) && text.ends_with(')') => {
            &text[before.len() + 1..text.len() - 1]
        }
        _ => text,
    }
}

/// The traits of `dyn Store + Send` or of the bound `Store + Send`; of any other
/// type the type itself.
fn traits_in(declared: &str) -> Vec<&str> {
    let text = trait_object(declared);
    let (mut traits, mut start, mut depth, mut before) = (Vec::new(), 0, 0, ' ');
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            // Not the arrow in `Fn(u8) -> u8`.
            '>' if before == '-' => {}
            '>' | ')' | ']' => depth -= 1,
            '+' if depth == 0 => {
                traits.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
        before = c;
    }
    traits.push(text[start..].trim());
    traits
}

/// The `Store` of an `Arc<Store>`: what a method call on a pointer of Rust's
/// standard library reaches, and what a future has when it is ready.
fn pointee(declared: &str) -> Option<&str> {
    let pointer = type_name("rs", declared)?;
    if !matches!(
        pointer.rsplit("::").next()?,
        "Arc"
            | "Box"
            | "BoxFuture"
            | "Cow"
            | "Future"
            | "Lazy"
            | "LazyCell"
            | "LazyLock"
            | "LocalBoxFuture"
            | "MutexGuard"
            | "Pin"
            | "Rc"
            | "Ref"
            | "RefMut"
            | "RwLockReadGuard"
            | "RwLockWriteGuard"
    ) {
        return None;
    }
    type_arguments(declared).first().copied()
}

/// The class a type annotation names, without references, pointers,
/// generic arguments or nullability: `&mut Repo<User>` → `Repo`,
/// `*store.Repo[*model.User]` → `store.Repo`, `Token | null` → `Token`,
/// `(*Config, error)` → `Config`, `Optional["Config"]` → `Config`. `None`
/// for an array, slice, map, tuple or function type: never a project class.
pub(super) fn type_name(family: &str, declared: &str) -> Option<String> {
    let mut text = declared.trim();
    // A Go result list: the first result.
    if family == "go" && text.starts_with('(') && text.ends_with(')') {
        text = text[1..text.len() - 1].split(',').next()?.trim();
        // `(cfg *Config, err error)`: named results.
        if let Some((_, ty)) = text.split_once(' ') {
            text = ty.trim();
        }
    }
    // A union: its first member that is not null.
    if text.contains('|') && family != "rs" {
        text = text
            .split('|')
            .map(str::trim)
            .find(|t| !matches!(*t, "null" | "undefined" | "None" | "nil" | ""))?;
    }
    if family == "rs" {
        text = trait_object(text);
    }
    let text = text.trim_matches(['"', '\'']);
    let mut text = text.trim();
    loop {
        let before = text;
        for prefix in [
            "&mut ",
            "&",
            "mut ",
            "dyn ",
            "impl ",
            "*",
            "readonly ",
            "const ",
            "final ",
        ] {
            text = text.strip_prefix(prefix).unwrap_or(text).trim_start();
        }
        // A lifetime: `&'a T`
        if let Some(rest) = text.strip_prefix('\'') {
            text = rest.split_once(' ').map_or("", |(_, t)| t).trim_start();
        }
        if text == before {
            break;
        }
    }
    if family == "python" {
        if let Some(inner) = text
            .strip_prefix("Optional[")
            .and_then(|t| t.strip_suffix(']'))
        {
            return type_name(family, inner);
        }
    }
    if text.starts_with('[')
        || text.starts_with('(')
        || text.starts_with('{')
        || text.ends_with("[]")
        || text.starts_with("map[")
        || text.starts_with("chan ")
        || text.starts_with("func")
        || text.starts_with("fn(")
    {
        return None;
    }
    let after_name: &[char] = match family {
        "go" | "python" => &['['],
        // `dyn Sink + Send`: the first bound.
        "rs" => &['<', '+'],
        _ => &['<'],
    };
    let text = text
        .split(after_name)
        .next()?
        .trim()
        .trim_end_matches('?')
        .trim();
    let is_path = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$'));
    is_path.then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::type_name;

    #[test]
    fn type_names_drop_references_generics_and_nullability() {
        let name = |family, text| type_name(family, text);
        assert_eq!(name("rs", "&mut Repo<User>").as_deref(), Some("Repo"));
        assert_eq!(name("rs", "&'a dyn Sink").as_deref(), Some("Sink"));
        assert_eq!(name("rs", "dyn Sink + Send").as_deref(), Some("Sink"));
        assert_eq!(name("rs", "&(dyn Sink + Sync)").as_deref(), Some("Sink"));
        assert_eq!(name("rs", "(Sink, Sink)"), None);
        assert_eq!(name("rs", "Self").as_deref(), Some("Self"));
        assert_eq!(name("rs", "&[String]"), None);
        assert_eq!(
            name("go", "*store.Repo[*model.User]").as_deref(),
            Some("store.Repo")
        );
        assert_eq!(name("go", "(*Config, error)").as_deref(), Some("Config"));
        assert_eq!(name("go", "[]*model.Order"), None);
        assert_eq!(name("js", "Token | null").as_deref(), Some("Token"));
        assert_eq!(
            name("js", "Repository<User>").as_deref(),
            Some("Repository")
        );
        assert_eq!(name("js", "string[]"), None);
        assert_eq!(name("jvm", "Map<String, String>").as_deref(), Some("Map"));
        assert_eq!(
            name("python", "Optional['Config']").as_deref(),
            Some("Config")
        );
        assert_eq!(name("python", "list[int]").as_deref(), Some("list"));
    }
}
