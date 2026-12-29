//! Rust: library types that have values of another type in them, and how one
//! comes out: `?`, `unwrap()` and a pattern for a `Result<Store, E>` or an
//! `Option<Store>`, `lock()` for a `Mutex<Store>`, a loop or an index for a
//! `Vec<Store>`.

use super::types::{type_name, Ty};
use crate::parser::ExpressionStep;

/// How many of the types in a type are read. The standard library has no
/// traits for a longer tuple either.
const MAX_HELD: usize = 12;

/// How a library type holds values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Holder {
    /// `Result<Store, E>`, `Option<Store>`: one or none.
    Choice,
    /// `Mutex<Store>`, `RefCell<Store>`, `Weak<Store>`: a method gives access.
    Cell,
    /// What `lock()` gives: the `Store` itself, or a `Result` with it.
    Guard,
    /// `Vec<Store>`, `[Store]`, `impl Iterator<Item = Store>`.
    Items,
    /// `HashMap<Key, Store>`, and an entry of it.
    Map,
    /// Any other: what comes out of it is not known.
    Other,
}

impl Holder {
    /// How the library type `name` holds values, and how many of its type
    /// arguments say of what type they are.
    fn of(name: &str) -> (Holder, usize) {
        match name {
            "Option" => (Holder::Choice, 1),
            "Result" => (Holder::Choice, 2),
            "ArcSwap" | "AtomicRefCell" | "Cell" | "DynAccess" | "FairMutex" | "Mutex"
            | "NonNull" | "OnceCell" | "OnceLock" | "ReentrantMutex" | "RefCell" | "RwLock"
            | "Weak" => (Holder::Cell, 1),
            "BTreeSet"
            | "BinaryHeap"
            | "DoubleEndedIterator"
            | "ExactSizeIterator"
            | "HashSet"
            | "IndexSet"
            | "IntoIterator"
            | "Iterator"
            | "LinkedList"
            | "ParallelIterator"
            | "Peekable"
            | "SmallVec"
            | "Vec"
            | "VecDeque" => (Holder::Items, 1),
            "AHashMap" | "BTreeMap" | "DashMap" | "FxHashMap" | "HashMap" | "IndexMap" => {
                (Holder::Map, 2)
            }
            _ => (Holder::Other, MAX_HELD),
        }
    }

    /// What a value with `held` in it is after one further step. `method`: the
    /// step names a method. `None` for a guard, where the step is one of what
    /// it guards.
    pub(super) fn after(self, held: &[Ty], step: &ExpressionStep, method: bool) -> Option<Ty> {
        // What a closure makes of the value, or the like.
        let other = || match held.iter().all(Ty::is_library) {
            true => Ty::External,
            false => Ty::Unknown,
        };
        Some(match (self, step) {
            (Holder::Choice | Holder::Guard, ExpressionStep::Try) => first(held),
            (_, ExpressionStep::Try) => Ty::Holding(self, held.to_vec()),
            (Holder::Choice | Holder::Guard, ExpressionStep::Part { variant, .. }) => {
                match (variant.as_deref(), first(held)) {
                    // `Some(store)` of a locked `Option<Store>`, `Ok(guard)` of
                    // the lock.
                    (Some("Some"), Ty::Holding(Holder::Choice, held)) if self == Holder::Guard => {
                        first(&held)
                    }
                    (Some("Some" | "Ok"), held) => held,
                    (Some("Err"), _) => nth(held, 1),
                    _ if self == Holder::Guard => return None,
                    _ => Ty::Unknown,
                }
            }
            (_, ExpressionStep::Part { .. }) => Ty::Unknown,
            (Holder::Choice | Holder::Items, ExpressionStep::Item) => first(held),
            (Holder::Map, ExpressionStep::Item) => Ty::Tuple(held.to_vec()),
            (Holder::Items, ExpressionStep::Index) => first(held),
            (Holder::Map, ExpressionStep::Index) => nth(held, 1),
            (_, ExpressionStep::Field(name)) if method => match self.gives(name, held) {
                Some(ty) => Ty::Giving(Box::new(ty)),
                None if self == Holder::Guard => return None,
                None => Ty::Giving(Box::new(other())),
            },
            (Holder::Guard, _) => return None,
            (_, ExpressionStep::Item) => Ty::Unknown,
            _ => other(),
        })
    }

    /// What `method` of a value with `held` in it gives.
    fn gives(self, method: &str, held: &[Ty]) -> Option<Ty> {
        let held_by = |holder| Some(Ty::Holding(holder, held.to_vec()));
        let one = |holder, ty| Some(Ty::Holding(holder, vec![ty]));
        match self {
            Holder::Choice => match method {
                "expect" | "get_or_insert" | "get_or_insert_with" | "insert" | "unwrap"
                | "unwrap_or" | "unwrap_or_default" | "unwrap_or_else" | "unwrap_unchecked" => {
                    Some(first(held))
                }
                "expect_err" | "unwrap_err" => Some(nth(held, 1)),
                "err" => one(Holder::Choice, nth(held, 1)),
                "as_deref" | "as_deref_mut" | "as_mut" | "as_ref" | "clone" | "cloned"
                | "copied" | "filter" | "inspect" | "inspect_err" | "or" | "replace" | "take"
                | "xor" => held_by(Holder::Choice),
                "context" | "map_err" | "ok" | "ok_or" | "ok_or_else" | "or_else" | "transpose"
                | "with_context" | "wrap_err" | "wrap_err_with" => one(Holder::Choice, first(held)),
                "into_iter" | "iter" | "iter_mut" => one(Holder::Items, first(held)),
                "flatten" => flattened(Holder::Choice, held),
                "is_err" | "is_none" | "is_ok" | "is_some" => Some(Ty::External),
                _ => None,
            },
            // With the locks of the standard library it is a `Result`, with
            // others the value; of a `OnceCell` an `Option`, of a `Cell` the value.
            Holder::Cell => match method {
                "get" | "get_mut" | "get_or_try_init" | "into_inner" | "lock" | "read"
                | "try_borrow" | "try_borrow_mut" | "try_lock" | "try_read" | "try_write"
                | "upgrade" | "write" => held_by(Holder::Guard),
                "as_mut" | "as_ref" | "blocking_lock" | "blocking_read" | "blocking_write"
                | "borrow" | "borrow_mut" | "get_or_init" | "load" | "load_full" | "lock_owned"
                | "read_owned" | "replace" | "take" | "write_owned" => Some(first(held)),
                "clone" => held_by(Holder::Cell),
                _ => None,
            },
            Holder::Guard => match method {
                "expect" | "unwrap" | "unwrap_or_else" | "unwrap_unchecked" => Some(first(held)),
                "context" | "map_err" | "ok" | "with_context" => held_by(Holder::Guard),
                _ => None,
            },
            Holder::Items => match method {
                "back" | "back_mut" | "find" | "first" | "first_mut" | "front" | "front_mut"
                | "get" | "get_mut" | "last" | "last_mut" | "max" | "max_by" | "max_by_key"
                | "min" | "min_by" | "min_by_key" | "next" | "next_back" | "next_if" | "nth"
                | "peek" | "peek_mut" | "pop" | "pop_back" | "pop_first" | "pop_front"
                | "pop_last" | "reduce" | "rfind" => held_by(Holder::Choice),
                // Of a `Vec` it is the value, of a `VecDeque` an `Option`.
                "remove" | "swap_remove" => held_by(Holder::Guard),
                "as_mut" | "as_mut_slice" | "as_ref" | "as_slice" | "by_ref" | "chain"
                | "clone" | "cloned" | "copied" | "cycle" | "drain" | "filter" | "fuse"
                | "inspect" | "into_iter" | "iter" | "iter_mut" | "par_iter" | "par_iter_mut"
                | "peekable" | "rev" | "skip" | "skip_while" | "split_off" | "step_by" | "take"
                | "take_while" | "to_vec" => held_by(Holder::Items),
                "enumerate" => one(Holder::Items, Ty::Tuple(vec![Ty::External, first(held)])),
                "chunks" | "chunks_exact" | "windows" => {
                    one(Holder::Items, Ty::Holding(Holder::Items, held.to_vec()))
                }
                "flatten" => flattened(Holder::Items, held),
                "contains" | "count" | "is_empty" | "len" | "position" => Some(Ty::External),
                _ => None,
            },
            Holder::Map => match method {
                "get" | "get_mut" | "insert" | "remove" | "swap_remove" => {
                    one(Holder::Choice, nth(held, 1))
                }
                "or_default" | "or_insert" | "or_insert_with" | "or_insert_with_key" => {
                    Some(nth(held, 1))
                }
                "into_values" | "values" | "values_mut" => one(Holder::Items, nth(held, 1)),
                "into_keys" | "keys" => one(Holder::Items, first(held)),
                "drain" | "into_iter" | "iter" | "iter_mut" | "range" | "range_mut" => {
                    one(Holder::Items, Ty::Tuple(held.to_vec()))
                }
                "first_key_value" | "get_key_value" | "last_key_value" | "pop_first"
                | "pop_last" | "remove_entry" => one(Holder::Choice, Ty::Tuple(held.to_vec())),
                "and_modify" | "as_mut" | "as_ref" | "clone" | "entry" => held_by(Holder::Map),
                "contains_key" | "is_empty" | "len" => Some(Ty::External),
                _ => None,
            },
            Holder::Other => None,
        }
    }
}

/// The `Store` of `Option<Store>`, the first of what a value has in it.
pub(super) fn first(held: &[Ty]) -> Ty {
    nth(held, 0)
}

/// Unknown where a type does not say it: the error of an `io::Result<Store>`.
fn nth(held: &[Ty], index: usize) -> Ty {
    held.get(index).cloned().unwrap_or(Ty::Unknown)
}

/// `Option<Option<Store>>` as an `Option<Store>`.
fn flattened(holder: Holder, held: &[Ty]) -> Option<Ty> {
    match held.first() {
        Some(Ty::Holding(_, inner)) => Some(Ty::Holding(holder, inner.clone())),
        _ => None,
    }
}

/// How the library type `declared` holds values, and their types: the `Store`
/// of an `Option<Store>`. `None` for a type without any in it.
pub(super) fn holder_of(declared: &str) -> Option<(Holder, Vec<&str>)> {
    if let Some(item) = array_item(declared) {
        return Some((Holder::Items, vec![item]));
    }
    let name = type_name("rs", declared)?;
    let (holder, count) = Holder::of(name.rsplit("::").next()?);
    let mut held = type_arguments(declared);
    held.truncate(count);
    (!held.is_empty()).then_some((holder, held))
}

/// Whether a type has more in one another than anybody writes.
pub(super) fn is_deep(declared: &str) -> bool {
    let mut depth = 0_usize;
    declared.chars().any(|c| {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth > 32
    })
}

/// The `Store` of `&[Store]`, `[Store; 3]`.
fn array_item(declared: &str) -> Option<&str> {
    let inside = referred(declared).strip_prefix('[')?;
    let item = inside[..end_of_argument(inside, ';')].trim();
    (!item.is_empty()).then_some(item)
}

/// `Name` and `Store` of `&(Name, Store)`.
pub(super) fn tuple_items(declared: &str) -> Option<Vec<&str>> {
    referred(declared).strip_prefix('(').map(arguments)
}

/// The type that a reference is to: `[Store]` of `&'a mut [Store]`.
fn referred(declared: &str) -> &str {
    let mut text = declared.trim_start();
    while let Some(referred) = text.strip_prefix('&') {
        text = referred.trim_start();
        if text.starts_with('\'') {
            text = text
                .split_once(char::is_whitespace)
                .map_or("", |(_, ty)| ty);
        }
        text = text.trim_start();
        text = text.strip_prefix("mut ").unwrap_or(text).trim_start();
    }
    text
}

/// The type arguments of `declared` without lifetimes: `Key` and `Store` of
/// `HashMap<Key, Store>`, `Store` of `Iterator<Item = Store>`.
pub(super) fn type_arguments(declared: &str) -> Vec<&str> {
    let inside = declared.split_once('<').map(|(_, inside)| inside);
    inside.map_or(Vec::new(), arguments)
}

/// The first types before the bracket that ends a list of them.
fn arguments(list: &str) -> Vec<&str> {
    let mut arguments = Vec::new();
    let mut next = Some(list);
    while let Some(rest) = next.filter(|_| arguments.len() < MAX_HELD) {
        let end = end_of_argument(rest, ',');
        let argument = rest[..end].trim();
        // `Item = Store`, but not the `=` in what an argument has in it.
        let named = argument.split_once('=').filter(|(name, _)| {
            let name = name.trim();
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        });
        if !argument.is_empty() && !argument.starts_with('\'') {
            arguments.push(named.map_or(argument, |(_, value)| value.trim()));
        }
        next = rest[end..].strip_prefix(',');
    }
    arguments
}

/// Where the first argument in `text` ends: at a `separator` or a closing
/// bracket that is not in a type of its own.
fn end_of_argument(text: &str, separator: char) -> usize {
    let (mut depth, mut before) = (0_i32, ' ');
    let end = text.find(|c| {
        match c {
            '<' | '(' | '[' => depth += 1,
            // Not the arrow in `Fn(u8) -> u8`.
            '>' if before == '-' => {}
            '>' | ')' | ']' => depth -= 1,
            _ => {}
        }
        before = c;
        depth < 0 || c == separator && depth == 0
    });
    end.unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::super::rust_modules::tests::rust_calls;
    use super::*;

    /// The functions of `body` that call `Store.load`, each with the label of its
    /// edge. `Other` has a method of the same name, so a guess is `ambiguous`.
    fn loads(body: &str) -> Vec<String> {
        let types = "pub struct Store;\nimpl Store {\n fn new() -> Store { Store }\n \
                     fn open() -> Result<Store, Failure> { Ok(Store) }\n fn load(&self) {}\n}\n\
                     pub struct Failure;\nimpl Failure { fn load(&self) {} }\n";
        let (edges, _) = rust_calls(&[("src/lib.rs", &format!("{types}{body}"))]);
        let edge = |edge: &String| {
            let (caller, target) = edge.strip_prefix("src/lib.rs:")?.split_once(" → ")?;
            let (target, label) = target.strip_prefix("src/lib.rs:")?.split_once(' ')?;
            let callee = target.strip_suffix(".load")?;
            Some(format!("{caller} {callee} {label}"))
        };
        edges.iter().filter_map(edge).collect()
    }

    #[test]
    fn a_result_or_an_option_gives_what_is_in_it() {
        let loads = loads(
            "struct Shelf { store: Option<Store> }\nimpl Shelf {\n \
             fn find(&self) -> Option<&Store> { self.store.as_ref() }\n \
             fn question(&self) -> Result<(), Failure> {\n  let store = Store::open()?;\n  store.load();\n  Ok(())\n }\n \
             fn unwrapped(&self) { Store::open().map_err(drop).unwrap().load(); }\n \
             fn field(&mut self) { self.store.as_mut().expect(\"a store\").load(); }\n \
             fn if_let(&self) {\n  if let Some(store) = self.find() {\n   store.load();\n  }\n }\n \
             fn let_else(&self) {\n  let Some(ref store) = self.store else { return };\n  store.load();\n }\n \
             fn matched(&self) {\n  match Store::open() {\n   Ok(store) => store.load(),\n   \
             Err(failure) if true => failure.load(),\n   Err(_) => {}\n  }\n }\n \
             fn same_name(&self, store: Option<Store>) {\n  match store {\n   Some(store) => store.load(),\n   None => {}\n  }\n }\n \
             fn error(&self) { Store::open().unwrap_err().load(); }\n}\n\
             type Result<T> = std::result::Result<T, Failure>;",
        );
        assert_eq!(
            loads,
            [
                "Shelf.error Failure exact",
                "Shelf.field Store exact",
                "Shelf.if_let Store exact",
                "Shelf.let_else Store exact",
                "Shelf.matched Failure exact",
                "Shelf.matched Store exact",
                "Shelf.question Store exact",
                "Shelf.same_name Store exact",
                "Shelf.unwrapped Store exact",
            ]
        );
    }

    /// The locks of the standard library give a `Result`, others the value.
    #[test]
    fn a_lock_gives_what_it_guards() {
        let loads = loads(
            "struct Shelf {\n std: Arc<Mutex<Store>>,\n slot: RwLock<Option<Store>>,\n \
             cell: RefCell<Option<Store>>,\n weak: Weak<Store>,\n once: OnceLock<Store>,\n lazy: LazyLock<Store>,\n}\n\
             impl Shelf {\n fn unwrapped(&self) { self.std.lock().unwrap().load(); }\n \
             async fn awaited(&self) { self.std.lock().await.load(); }\n \
             fn matched(&self) {\n  if let Ok(store) = self.std.lock() {\n   store.load();\n  }\n }\n \
             fn slot(&self) {\n  if let Some(store) = &*self.slot.read().unwrap() {\n   store.load();\n  }\n }\n \
             fn direct_slot(&self) {\n  if let Some(store) = self.slot.write().as_mut() {\n   store.load();\n  }\n }\n \
             fn cell(&self) { self.cell.borrow().as_ref().unwrap().load(); }\n \
             fn weak(&self) {\n  let Some(store) = self.weak.upgrade() else { return };\n  store.load();\n }\n \
             fn once(&self) { self.once.get_or_init(Store::new).load(); }\n \
             fn lazy(&self) { self.lazy.load(); }\n}",
        );
        let functions = [
            "awaited",
            "cell",
            "direct_slot",
            "lazy",
            "matched",
            "once",
            "slot",
            "unwrapped",
            "weak",
        ];
        assert_eq!(
            loads,
            functions.map(|name| format!("Shelf.{name} Store exact"))
        );
    }

    #[test]
    fn a_loop_and_an_index_give_one_of_the_items() {
        let loads = loads(
            "fn each(stores: &[Store]) {\n for store in stores {\n  store.load();\n }\n}\n\
             fn counted(stores: Vec<Arc<Store>>) {\n for (i, store) in stores.iter().enumerate() {\n  store.load();\n }\n}\n\
             fn of_map(stores: HashMap<String, Store>) {\n for (_, store) in &stores {\n  store.load();\n }\n}\n\
             fn keys(stores: BTreeMap<Store, String>) {\n for store in stores.keys() {\n  store.load();\n }\n}\n\
             fn index(stores: Vec<Store>, named: HashMap<u8, Store>) {\n stores[0].load();\n}\n\
             fn named(named: HashMap<u8, Store>) { named[&1].load(); }\n\
             fn last(stores: impl Iterator<Item = Store>) { stores.last().unwrap().load(); }\n\
             fn entry(mut stores: HashMap<u8, Store>) { stores.entry(1).or_default().load(); }\n\
             fn popped(mut stores: Vec<Option<Store>>) {\n while let Some(Some(store)) = stores.pop() {\n  store.load();\n }\n}",
        );
        let functions = [
            "counted", "each", "entry", "index", "keys", "last", "named", "of_map", "popped",
        ];
        assert_eq!(loads, functions.map(|name| format!("{name} Store exact")));
    }

    #[test]
    fn a_pattern_gives_the_part_that_it_names() {
        let loads = loads(
            "enum Screen { List(u8, Store), Form { store: Store, failure: Failure }, Empty }\n\
             struct Pair { store: Store, failure: Failure }\nstruct Shelf(Store);\n\
             fn pair() -> (Failure, Store) { (Failure, Store) }\n\
             fn variant(screen: Screen) {\n match screen {\n  Screen::List(_, store) => store.load(),\n  \
             Screen::Form { failure, .. } => failure.load(),\n  Screen::Empty => {}\n }\n}\n\
             fn fields(pair: Pair) {\n let Pair { store: kept, .. } = pair;\n kept.load();\n}\n\
             fn position() {\n let (_, store) = pair();\n store.load();\n}\n\
             fn newtype(shelf: Shelf) { shelf.0.load(); }\n\
             fn opened(shelf: Shelf) {\n let Shelf(store) = shelf;\n store.load();\n}",
        );
        assert_eq!(
            loads,
            [
                "fields Store exact",
                "newtype Store exact",
                "opened Store exact",
                "position Store exact",
                "variant Failure exact",
                "variant Store exact",
            ]
        );
    }

    /// `Self` and an imported variant name the type as well.
    #[test]
    fn a_pattern_may_name_its_type_in_any_way() {
        let loads = loads(
            "mod screen {\n use super::*;\n pub enum Screen { List(Store), Form { store: Store } }\n \
             impl Screen {\n  fn own(&self) {\n   match self {\n    Self::List(store) => store.load(),\n    \
             Self::Form { store } => store.load(),\n   }\n  }\n }\n}\n\
             use screen::Screen::{self, *};\n\
             fn imported(screen: Screen) {\n match screen {\n  List(store) => store.load(),\n  \
             Form { store } => store.load(),\n }\n}\n\
             fn named(screen: Screen) {\n use screen::Screen::List;\n \
             if let List(store) = screen {\n  store.load();\n }\n}\n\
             fn either(found: Result<Store, Store>) {\n match found {\n  Ok(store) | Err(store) => store.load(),\n }\n}\n\
             struct Shelf { store: Store }\nimpl Shelf {\n fn taken(self) {\n  \
             let Self { store } = self;\n  store.load();\n }\n}",
        );
        assert_eq!(
            loads,
            [
                "Screen.own Store exact",
                "Shelf.taken Store exact",
                "either Store exact",
                "imported Store exact",
                "named Store exact",
            ]
        );
    }

    /// A file made for it must exhaust neither the stack nor the time.
    #[test]
    fn a_type_of_any_size_is_read() {
        for (open, close) in [
            ("Option<", ">"),
            ("(", ",)"),
            ("&[", "]"),
            ("Box<dyn Fn(", ")>"),
        ] {
            let (open, close) = (open.repeat(1_000), close.repeat(1_000));
            let body = format!("fn run(store: {open}Store{close}) {{ store.load(); }}");
            assert!(loads(&body).len() <= 1);
        }
        // Each holds the one before a thousand times.
        let aliases = (1..9).map(|i| {
            let before = format!("T{}, ", i - 1).repeat(1_000);
            format!("type T{i} = ({before});\n")
        });
        let aliases: String = aliases.collect();
        loads(&format!(
            "type T0 = Store;\n{aliases}fn run(stores: T8) {{ stores.0.load(); }}"
        ));
    }

    /// Where the type does not say what comes out, the call is open, and an
    /// answer says that it may be missing.
    #[test]
    fn what_a_type_does_not_say_is_open() {
        let source = "pub struct Store;\nimpl Store { fn load(&self) {} }\n\
                      struct A;\nimpl A { fn load(&self) {} }\nstruct B;\nimpl B { fn load(&self) {} }\n\
                      trait OrLog { fn or_log(self); }\n\
                      struct Shelves;\nimpl Iterator for Shelves {\n type Item = Store;\n \
                      fn next(&mut self) -> Option<Self::Item> { None }\n}\n";
        let open = |body: &str| {
            let (_, stats) = rust_calls(&[("src/lib.rs", &format!("{source}{body}"))]);
            let open = stats.too_many_candidates + stats.library_method + stats.unresolved;
            (open, stats.library)
        };
        // Three types have a `load`: no edge, and none of a library either.
        for body in [
            "fn run(from: Receiver<Store>) {\n let store = from.recv();\n store.load();\n}",
            "fn run(shelves: Shelves) {\n let store = shelves.next().unwrap();\n store.load();\n}",
            "fn run(stores: Vec<Store>) {\n let (.., store) = stores.split_at(1);\n store.load();\n}",
            "fn run(result: Result<u8, Store>) { result.or_log(); }",
        ] {
            assert_eq!(open(body).0, 1, "{body}");
        }
        // A text in it is no value of the project.
        let body =
            "fn run(name: Option<String>) {\n if let Some(name) = name {\n  name.load();\n }\n}";
        assert_eq!(open(body), (0, 1));
    }

    #[test]
    fn the_types_in_a_type_are_found() {
        let arguments = |declared| type_arguments(declared);
        assert_eq!(arguments("Result<Store, Error>"), ["Store", "Error"]);
        assert_eq!(
            arguments("HashMap<Key, Vec<(A, B)>>"),
            ["Key", "Vec<(A, B)>"]
        );
        assert_eq!(arguments("Cow<'a, Store>"), ["Store"]);
        assert_eq!(
            arguments("impl Iterator<Item = &'a Store> + 'a"),
            ["&'a Store"]
        );
        assert_eq!(
            arguments("Lazy<Store, fn(A, B) -> Store>"),
            ["Store", "fn(A, B) -> Store"]
        );
        assert_eq!(
            arguments("Box<dyn Iterator<Item = Store>>"),
            ["dyn Iterator<Item = Store>"]
        );
        for none in ["Store", "", "Store<", "<", ">,<", "Store<>", "Ref<'a>"] {
            assert!(arguments(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn a_library_type_says_how_it_holds_values() {
        let holds = |declared| holder_of(declared);
        assert_eq!(
            holds("io::Result<Store>"),
            Some((Holder::Choice, vec!["Store"]))
        );
        assert_eq!(
            holds("&'a mut Option<Store>"),
            Some((Holder::Choice, vec!["Store"]))
        );
        assert_eq!(
            holds("HashMap<Key, Store, S>"),
            Some((Holder::Map, vec!["Key", "Store"]))
        );
        assert_eq!(
            holds("&'a mut [Store]"),
            Some((Holder::Items, vec!["Store"]))
        );
        assert_eq!(
            holds("[[Store; 2]; 3]"),
            Some((Holder::Items, vec!["[Store; 2]"]))
        );
        assert_eq!(
            holds("Sender<Store, E>"),
            Some((Holder::Other, vec!["Store", "E"]))
        );
        for none in [
            "String",
            "HashMap",
            "&str",
            "(Store, Store)",
            "[",
            "&",
            "&'a",
        ] {
            assert_eq!(holds(none), None, "{none}");
        }
    }

    #[test]
    fn the_types_in_a_tuple_are_found() {
        assert_eq!(
            tuple_items("&'a (Key, Vec<Store>)"),
            Some(vec!["Key", "Vec<Store>"])
        );
        assert_eq!(tuple_items("()"), Some(vec![]));
        assert_eq!(tuple_items("Store"), None);
    }
}
