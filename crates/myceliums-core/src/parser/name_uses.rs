//! Names that the code uses without calling them (#220): `parse` in
//! `list.map(parse)`, `UserCard` in `<UserCard />`, `cached` in `@cached`.
//!
//! Only the place of a name is read here, never what it stands for: `parse`
//! may be a function, a parameter or a library's. The call resolver decides
//! ([`crate::resolver::CallResolver::resolve_name_uses`]).
//!
//! A name counts where the language takes a value: an argument, the right
//! side of an assignment, an element of a list, a returned value. An export
//! (`export default save`) hands nothing over and does not count.
//!
//! | Language | What is read |
//! |---|---|
//! | TypeScript, JavaScript | names, `this.save`, `save.bind(this)`; JSX elements; decorators |
//! | Python | names, `self.save`; decorators |
//! | Go | names, `s.save`, `pkg.Save` |
//! | Rust | names and paths (`Self::parse`) |
//! | Java, Kotlin | method references (`this::save`, `::save`) |
//! | C# | method groups (`list.Select(Parse)`, `Click += OnClick`) |
//! | C, C++ | names, `&save`, `&Store::save` |
//! | PHP | `save(...)`, `[$this, 'save']`, names given to `usort` and the like |
//! | Ruby | `method(:save)`, callbacks of a class (`before_action :auth`) |

use super::common::name_position;
use super::{BindingValue, CallForm, CallReference, ExpressionStep, SourceLanguage, SourceParser};
use super::{NamePosition, TypeBinding};
use crate::leads_to::How;
use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// A name in the code that no function calls there.
#[derive(Debug, Clone)]
pub struct NameUse {
    /// The name in its place, written down like a call of it.
    pub name: CallReference,
    /// How the code uses it.
    pub how: How,
}

impl NameUse {
    /// The line the use is written in. For a decorator, `name.line` is that
    /// of the definition it decorates, which is what uses it.
    pub fn line(&self) -> u32 {
        match self.how {
            How::Decorator | How::Route | How::Event => {
                self.name.name_at.map_or(self.name.line, |at| at.line)
            }
            _ => self.name.line,
        }
    }
}

/// PHP functions that call the function named by one of their arguments.
const PHP_CALLS_BY_NAME: &[&str] = &[
    "add_action",
    "add_filter",
    "add_shortcode",
    "array_filter",
    "array_map",
    "array_reduce",
    "array_walk",
    "array_walk_recursive",
    "call_user_func",
    "call_user_func_array",
    "forward_static_call",
    "iterator_apply",
    "ob_start",
    "preg_replace_callback",
    "register_activation_hook",
    "register_deactivation_hook",
    "register_shutdown_function",
    "set_error_handler",
    "set_exception_handler",
    "spl_autoload_register",
    "uasort",
    "uksort",
    "usort",
];

/// What the walk over one file collects.
struct Uses<'t> {
    found: Vec<NameUse>,
    /// The parameters and variables of functions, with the lines that see
    /// them, in the languages whose bindings are extracted.
    variables: HashMap<&'t str, Vec<(u32, u32)>>,
    /// The nodes of what a TypeScript module exports, `module.exports =
    /// { save, load }`: an export hands nothing over.
    exported: HashSet<usize>,
}

impl<'t> Uses<'t> {
    /// Whether `name` is a parameter or variable in `line`.
    fn is_variable(&self, name: &str, line: u32) -> bool {
        self.variables
            .get(name)
            .is_some_and(|scopes| scopes.iter().any(|&(from, to)| from <= line && line <= to))
    }
}

/// A name as the code writes it: the name itself, what stands before it, and
/// how a call of it would name its target.
type Named = (String, Option<Vec<ExpressionStep>>, CallForm);

impl SourceParser {
    /// Every use of a name below `root`, and the calls outside every function
    /// (`top_level`).
    pub(super) fn extract_name_uses(
        &self,
        root: Node,
        source: &[u8],
        bindings: &[TypeBinding],
        top_level: &[CallReference],
    ) -> Vec<NameUse> {
        let mut variables: HashMap<&str, Vec<(u32, u32)>> = HashMap::new();
        for binding in bindings {
            let is_local = binding.owner.is_none()
                && binding.scope.1 != u32::MAX
                && !matches!(binding.value, BindingValue::Export(_));
            if is_local {
                variables
                    .entry(&binding.name)
                    .or_default()
                    .push(binding.scope);
            }
        }
        let mut uses = Uses {
            found: Vec::new(),
            variables,
            exported: HashSet::new(),
        };
        self.walk_name_uses(root, source, &mut uses);
        // `@cached(60)` is a decorator, not a call.
        let decorators: HashSet<NamePosition> = uses
            .found
            .iter()
            .filter(|used| used.how == How::Decorator)
            .filter_map(|used| used.name.name_at)
            .collect();
        let lines = LazyCell::new(|| source.split(|byte| *byte == b'\n').collect::<Vec<_>>());
        uses.found.extend(
            top_level
                .iter()
                .filter(|call| !call.name_at.is_some_and(|at| decorators.contains(&at)))
                .filter(|call| call.form != CallForm::Unknown || has_no_receiver(call, &lines))
                .map(|name| NameUse {
                    name: name.clone(),
                    how: How::TopLevel,
                }),
        );
        uses.found
    }

    fn walk_name_uses<'t>(&self, node: Node<'t>, source: &'t [u8], uses: &mut Uses<'t>) {
        match self.lang {
            SourceLanguage::TypeScript
            | SourceLanguage::Tsx
            | SourceLanguage::JavaScript
            | SourceLanguage::Vue
            | SourceLanguage::Svelte => self.ts_name_uses(node, source, uses),
            SourceLanguage::Python => self.py_name_uses(node, source, uses),
            SourceLanguage::Go => self.go_name_uses(node, source, uses),
            SourceLanguage::Rust => self.rust_name_uses(node, source, uses),
            SourceLanguage::Java => self.java_name_uses(node, source, uses),
            SourceLanguage::Kotlin => self.kotlin_name_uses(node, source, uses),
            SourceLanguage::CSharp => {
                if node.kind() == "method_declaration" || node.kind() == "constructor_declaration" {
                    self.csharp_variables(node, node, source, uses);
                }
                self.csharp_name_uses(node, source, uses);
            }
            SourceLanguage::C | SourceLanguage::Cpp => {
                if node.kind() == "function_definition" {
                    self.c_variables(node, node, source, uses);
                }
                self.c_name_uses(node, source, uses);
            }
            SourceLanguage::Php => self.php_name_uses(node, source, uses),
            SourceLanguage::Ruby => self.ruby_name_uses(node, source, uses),
            _ => return,
        }
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.walk_name_uses(child, source, uses);
        }
    }

    /// Notes that `node` names `named`, used in the line `used_at` counts
    /// for: the decorated definition for a decorator, else its own.
    fn note_use(
        &self,
        node: Node,
        used_at: Node,
        named: Named,
        how: How,
        source: &[u8],
        uses: &mut Uses,
    ) {
        let (callee_name, chain, form) = named;
        let line = used_at.start_position().row as u32 + 1;
        if chain.is_none() && uses.is_variable(&callee_name, line) {
            return;
        }
        uses.found.push(NameUse {
            name: CallReference {
                name_at: name_position(node, &callee_name, source),
                callee_name,
                line,
                chain,
                form,
                ..CallReference::default()
            },
            how,
        });
    }

    /// `name` behind `receiver`, as a call of it would have it.
    fn member(mut receiver: Vec<ExpressionStep>, name: &str, form: CallForm) -> Named {
        receiver.push(ExpressionStep::Field(name.to_string()));
        receiver.push(ExpressionStep::Call);
        (name.to_string(), Some(receiver), form)
    }

    // --- TypeScript, JavaScript -------------------------------------------

    fn ts_name_uses<'t>(&self, node: Node<'t>, source: &'t [u8], uses: &mut Uses<'t>) {
        let is_exported = uses.exported.contains(&node.id());
        let exports = match node.kind() {
            "export_statement" => true,
            "assignment_expression" => self.assigns_exports(node, source),
            _ => is_exported,
        };
        if exports {
            const PARTS: &[&str] = &[
                "object",
                "pair",
                "array",
                "parenthesized_expression",
                "as_expression",
                "satisfies_expression",
            ];
            let cursor = &mut node.walk();
            let parts = node.named_children(cursor);
            let parts = parts.filter(|part| PARTS.contains(&part.kind()));
            uses.exported.extend(parts.map(|part| part.id()));
        }
        let mut value = |node: Option<Node<'t>>| {
            if let Some(node) = node {
                self.ts_value(node, source, uses);
            }
        };
        match node.kind() {
            "object" | "pair" | "array" if is_exported => {}
            "object" => {
                let cursor = &mut node.walk();
                node.named_children(cursor)
                    .filter(|n| n.kind() == "shorthand_property_identifier")
                    .for_each(|n| value(Some(n)));
            }
            "arguments" | "array" => {
                let cursor = &mut node.walk();
                node.named_children(cursor).for_each(|n| value(Some(n)));
            }
            "jsx_expression" | "return_statement" => value(node.named_child(0)),
            "pair"
            | "variable_declarator"
            | "public_field_definition"
            | "field_definition"
            | "required_parameter"
            | "optional_parameter" => value(node.child_by_field_name("value")),
            "assignment_expression" => {
                if !self.assigns_exports(node, source) {
                    value(node.child_by_field_name("right"));
                }
            }
            "augmented_assignment_expression" | "assignment_pattern" => {
                value(node.child_by_field_name("right"))
            }
            // `() => save`
            "arrow_function" => value(node.child_by_field_name("body")),
            "ternary_expression" => {
                value(node.child_by_field_name("consequence"));
                value(node.child_by_field_name("alternative"));
            }
            "binary_expression" => {
                let operator = node.child_by_field_name("operator").map(|o| o.kind());
                if matches!(operator, Some("||" | "??")) {
                    value(node.child_by_field_name("left"));
                }
                if matches!(operator, Some("||" | "??" | "&&")) {
                    value(node.child_by_field_name("right"));
                }
            }
            "jsx_opening_element" | "jsx_self_closing_element" => {
                let element = node.child_by_field_name("name");
                // `<div>` is an element of the page, `<UserCard>` a component.
                let component = element.filter(|name| {
                    name.kind() == "member_expression"
                        || self
                            .node_text(*name, source)
                            .starts_with(|c: char| c.is_uppercase())
                });
                if let Some(name) = component {
                    if let Some(named) = self.ts_named(name, source) {
                        self.note_use(name, name, named, How::Component, source, uses);
                    }
                }
            }
            "decorator" => {
                let used = node.named_child(0).map(|n| match n.kind() {
                    "call_expression" => n.child_by_field_name("function").unwrap_or(n),
                    _ => n,
                });
                if let Some((name, named)) =
                    used.and_then(|name| Some((name, self.ts_named(name, source)?)))
                {
                    let decorated = ts_decorated(node).unwrap_or(node);
                    self.note_use(name, decorated, named, How::Decorator, source, uses);
                }
            }
            _ => {}
        }
    }

    /// `module.exports = …`, `exports.save = …`
    fn assigns_exports(&self, assignment: Node, source: &[u8]) -> bool {
        assignment.child_by_field_name("left").is_some_and(|left| {
            let left = self.node_text(left, source);
            left.starts_with("module.exports") || left.starts_with("exports.")
        })
    }

    fn ts_value(&self, node: Node, source: &[u8], uses: &mut Uses) {
        match node.kind() {
            "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => {
                if let Some(inner) = node.named_child(0) {
                    self.ts_value(inner, source, uses);
                }
            }
            // `this.save.bind(this)`
            "call_expression" => {
                let bound = node.child_by_field_name("function").filter(|function| {
                    function
                        .child_by_field_name("property")
                        .is_some_and(|property| self.node_text(property, source) == "bind")
                });
                if let Some(object) = bound.and_then(|f| f.child_by_field_name("object")) {
                    self.ts_value(object, source, uses);
                }
            }
            _ => {
                if let Some(named) = self.ts_named(node, source) {
                    self.note_use(node, node, named, How::Value, source, uses);
                }
            }
        }
    }

    fn ts_named(&self, node: Node, source: &[u8]) -> Option<Named> {
        match node.kind() {
            "identifier" | "shorthand_property_identifier" => {
                let name = self.node_text(node, source).to_string();
                Some((name, None, CallForm::Bare))
            }
            "member_expression" => {
                let property = node.child_by_field_name("property")?;
                let mut receiver = Vec::new();
                self.collect_ts_chain_steps(
                    node.child_by_field_name("object")?,
                    source,
                    &mut receiver,
                );
                let name = self.node_text(property, source);
                Some(Self::member(receiver, name, CallForm::Member))
            }
            _ => None,
        }
    }

    // --- Python -------------------------------------------------------------

    fn py_name_uses<'t>(&self, node: Node<'t>, source: &'t [u8], uses: &mut Uses<'t>) {
        let mut value = |node: Option<Node<'t>>| {
            if let Some(node) = node {
                self.py_value(node, source, uses);
            }
        };
        match node.kind() {
            // Not the bases of a class, which are an argument list too.
            "argument_list" if !is_a(node.parent(), "class_definition") => {
                let cursor = &mut node.walk();
                node.named_children(cursor).for_each(|n| value(Some(n)));
            }
            "list" | "tuple" | "set" | "expression_list" => {
                let cursor = &mut node.walk();
                node.named_children(cursor).for_each(|n| value(Some(n)));
            }
            "keyword_argument"
            | "default_parameter"
            | "typed_default_parameter"
            | "named_expression"
            | "pair" => value(node.child_by_field_name("value")),
            "assignment" => value(node.child_by_field_name("right")),
            "return_statement" | "yield" => value(node.named_child(0)),
            "lambda" => value(node.child_by_field_name("body")),
            // `a if condition else b`
            "conditional_expression" => {
                value(node.named_child(0));
                value(node.named_child(2));
            }
            "boolean_operator" => {
                value(node.child_by_field_name("left"));
                value(node.child_by_field_name("right"));
            }
            "decorator" => {
                let used = node.named_child(0).map(|n| match n.kind() {
                    "call" => n.child_by_field_name("function").unwrap_or(n),
                    _ => n,
                });
                if let Some((name, named)) =
                    used.and_then(|name| Some((name, self.py_named(name, source)?)))
                {
                    let decorated = node
                        .parent()
                        .and_then(|parent| parent.child_by_field_name("definition"))
                        .unwrap_or(node);
                    self.note_use(name, decorated, named, How::Decorator, source, uses);
                }
            }
            _ => {}
        }
    }

    fn py_value(&self, node: Node, source: &[u8], uses: &mut Uses) {
        if node.kind() == "parenthesized_expression" {
            if let Some(inner) = node.named_child(0) {
                self.py_value(inner, source, uses);
            }
        } else if let Some(named) = self.py_named(node, source) {
            self.note_use(node, node, named, How::Value, source, uses);
        }
    }

    fn py_named(&self, node: Node, source: &[u8]) -> Option<Named> {
        match node.kind() {
            "identifier" => {
                let name = self.node_text(node, source).to_string();
                Some((name, None, CallForm::Bare))
            }
            "attribute" => {
                let attribute = node.child_by_field_name("attribute")?;
                let mut receiver = Vec::new();
                self.collect_py_chain_steps(
                    node.child_by_field_name("object")?,
                    source,
                    &mut receiver,
                );
                let name = self.node_text(attribute, source);
                Some(Self::member(receiver, name, CallForm::Member))
            }
            _ => None,
        }
    }

    // --- Go -----------------------------------------------------------------

    fn go_name_uses<'t>(&self, node: Node<'t>, source: &'t [u8], uses: &mut Uses<'t>) {
        let is_value = match node.kind() {
            "argument_list" => true,
            // The value of `Handler: save`, an element of `{save, load}`.
            "literal_element" => match node.parent() {
                Some(pair) if pair.kind() == "keyed_element" => {
                    pair.child_by_field_name("value") == Some(node)
                }
                _ => true,
            },
            // The right side of an assignment, what a function returns.
            "expression_list" => node.parent().is_some_and(|parent| {
                parent.kind() == "return_statement"
                    || ["right", "value"]
                        .iter()
                        .any(|field| parent.child_by_field_name(field) == Some(node))
            }),
            _ => false,
        };
        if is_value {
            let cursor = &mut node.walk();
            for value in node.named_children(cursor) {
                self.go_value(value, source, uses);
            }
        }
    }

    fn go_value(&self, node: Node, source: &[u8], uses: &mut Uses) {
        let named = match node.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = node.named_child(0) {
                    self.go_value(inner, source, uses);
                }
                return;
            }
            "identifier" => {
                let name = self.node_text(node, source).to_string();
                (name, None, CallForm::Bare)
            }
            "selector_expression" => {
                let (Some(operand), Some(field)) = (
                    node.child_by_field_name("operand"),
                    node.child_by_field_name("field"),
                ) else {
                    return;
                };
                let mut receiver = Vec::new();
                self.collect_go_chain_steps(operand, source, &mut receiver);
                Self::member(receiver, self.node_text(field, source), CallForm::Member)
            }
            _ => return,
        };
        self.note_use(node, node, named, How::Value, source, uses);
    }

    // --- Rust ---------------------------------------------------------------

    fn rust_name_uses<'t>(&self, node: Node<'t>, source: &'t [u8], uses: &mut Uses<'t>) {
        let mut value = |node: Option<Node<'t>>| {
            if let Some(node) = node {
                self.rust_value(node, source, uses);
            }
        };
        match node.kind() {
            "arguments" | "array_expression" | "tuple_expression" => {
                let cursor = &mut node.walk();
                node.named_children(cursor).for_each(|n| value(Some(n)));
            }
            "field_initializer" | "let_declaration" | "static_item" | "const_item"
            | "match_arm" => value(node.child_by_field_name("value")),
            "assignment_expression" => value(node.child_by_field_name("right")),
            "return_expression" => value(node.named_child(0)),
            "shorthand_field_initializer" => {
                let cursor = &mut node.walk();
                node.named_children(cursor)
                    .filter(|n| n.kind() == "identifier")
                    .for_each(|n| value(Some(n)));
            }
            _ => {}
        }
    }

    fn rust_value(&self, node: Node, source: &[u8], uses: &mut Uses) {
        match node.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = node.named_child(0) {
                    self.rust_value(inner, source, uses);
                }
            }
            // `&parse`, `parse as fn(&str)`
            "reference_expression" | "type_cast_expression" => {
                if let Some(inner) = node.child_by_field_name("value") {
                    self.rust_value(inner, source, uses);
                }
            }
            // `parse::<User>`
            "generic_function" => {
                if let Some(inner) = node.child_by_field_name("function") {
                    self.rust_value(inner, source, uses);
                }
            }
            "identifier" | "scoped_identifier" => {
                let mut path = self.rust_path_steps(node, source);
                let named = match path.pop() {
                    Some(ExpressionStep::Ident(name)) => (name, None, CallForm::Bare),
                    Some(ExpressionStep::Field(name)) => {
                        Self::member(path, &name, CallForm::Member)
                    }
                    _ => return,
                };
                self.note_use(node, node, named, How::Value, source, uses);
            }
            _ => {}
        }
    }

    // --- Java, Kotlin -------------------------------------------------------

    fn java_name_uses(&self, node: Node, source: &[u8], uses: &mut Uses) {
        if node.kind() != "method_reference" {
            return;
        }
        let count = node.child_count() as u32;
        let (Some(receiver), Some(method)) = (
            node.child(0),
            count.checked_sub(1).and_then(|i| node.child(i)),
        ) else {
            return;
        };
        let mut steps = Vec::new();
        self.collect_java_chain_steps(receiver, source, &mut steps);
        let named = match method.kind() {
            "identifier" => Self::member(steps, self.node_text(method, source), CallForm::Member),
            // `User::new`
            _ => match steps.pop() {
                Some(ExpressionStep::Ident(class)) if steps.is_empty() => {
                    (class, None, CallForm::New)
                }
                _ => return,
            },
        };
        self.note_use(node, node, named, How::Value, source, uses);
    }

    fn kotlin_name_uses(&self, node: Node, source: &[u8], uses: &mut Uses) {
        let parts: Vec<Node> = node.named_children(&mut node.walk()).collect();
        let named = match (node.kind(), parts.as_slice()) {
            // `::save`
            ("callable_reference", [name]) if name.kind() == "identifier" => {
                let name = self.node_text(*name, source).to_string();
                (name, None, CallForm::Unknown)
            }
            // `this::save`, `Store::save`
            ("navigation_expression", [receiver, name])
                if self.node_text(*name, source) != "class"
                    && node.children(&mut node.walk()).any(|c| c.kind() == "::") =>
            {
                let step = match receiver.kind() {
                    "this_expression" => ExpressionStep::This,
                    "identifier" => {
                        ExpressionStep::Ident(self.node_text(*receiver, source).to_string())
                    }
                    _ => return,
                };
                Self::member(vec![step], self.node_text(*name, source), CallForm::Unknown)
            }
            _ => return,
        };
        self.note_use(node, node, named, How::Value, source, uses);
    }

    // --- C# -------------------------------------------------------------------

    fn csharp_name_uses<'t>(&self, node: Node<'t>, source: &'t [u8], uses: &mut Uses<'t>) {
        let mut value = |node: Option<Node<'t>>| {
            if let Some(node) = node {
                self.csharp_value(node, source, uses);
            }
        };
        let named_child = |i: usize| node.named_child(i as u32);
        match node.kind() {
            // `Select(Parse)`, `Select(selector: Parse)`
            "argument" if !self.is_only_named(node, source) => value(
                node.named_child_count()
                    .checked_sub(1)
                    .and_then(named_child),
            ),
            "variable_declarator" => value(
                node.named_child_count()
                    .checked_sub(1)
                    .filter(|last| *last > 0)
                    .and_then(named_child),
            ),
            "assignment_expression" => value(node.child_by_field_name("right")),
            "return_statement" | "arrow_expression_clause" => value(node.named_child(0)),
            "initializer_expression" => {
                let cursor = &mut node.walk();
                node.named_children(cursor).for_each(|n| value(Some(n)));
            }
            "conditional_expression" => {
                value(node.child_by_field_name("consequence"));
                value(node.child_by_field_name("alternative"));
            }
            _ => {}
        }
    }

    /// Whether the argument `node` is that of a `nameof`, whose string does
    /// not run what it names. It does in an attribute
    /// (`[MemberData(nameof(Cases))]`) and in `GetMethod(nameof(Save))`.
    fn is_only_named(&self, node: Node, source: &[u8]) -> bool {
        /// The call that gets `argument`.
        fn call_with(argument: Node<'_>) -> Option<Node<'_>> {
            argument.parent()?.parent()
        }
        let calls = |call: Node, named: &dyn Fn(&str) -> bool| {
            call.child_by_field_name("function")
                .is_some_and(|function| {
                    let name = function.child_by_field_name("name").unwrap_or(function);
                    named(self.node_text(name, source))
                })
        };
        let Some(call) = call_with(node).filter(|call| calls(*call, &|name| name == "nameof"))
        else {
            return false;
        };
        !call.parent().is_some_and(|outer| match outer.kind() {
            "attribute_argument" => true,
            _ => call_with(outer).is_some_and(|call| calls(call, &|name| name.ends_with("Method"))),
        })
    }

    fn csharp_value(&self, node: Node, source: &[u8], uses: &mut Uses) {
        let simple = |node: Node| match node.kind() {
            "identifier" => Some(self.node_text(node, source).to_string()),
            // `Parse<User>`
            "generic_name" => node
                .named_child(0)
                .map(|name| self.node_text(name, source).to_string()),
            _ => None,
        };
        let named = match node.kind() {
            "member_access_expression" => {
                let receiver = node.child_by_field_name("expression");
                let step = receiver.and_then(|receiver| match receiver.kind() {
                    "this" | "this_expression" => Some(ExpressionStep::This),
                    _ => simple(receiver).map(ExpressionStep::Ident),
                });
                let name = node.child_by_field_name("name").and_then(simple);
                step.zip(name)
                    .map(|(step, name)| Self::member(vec![step], &name, CallForm::Unknown))
            }
            _ => simple(node).map(|name| (name, None, CallForm::Unknown)),
        };
        if let Some(named) = named {
            self.note_use(node, node, named, How::Value, source, uses);
        }
    }

    /// The parameters and variables of the C# method `method`, below `node`.
    fn csharp_variables<'t>(
        &self,
        node: Node<'t>,
        method: Node,
        source: &'t [u8],
        uses: &mut Uses<'t>,
    ) {
        let name = match node.kind() {
            "parameter"
            | "variable_declarator"
            | "declaration_expression"
            | "declaration_pattern" => node.child_by_field_name("name"),
            "foreach_statement" => node.child_by_field_name("left"),
            "implicit_parameter" => Some(node),
            _ => None,
        };
        if let Some(name) = name.and_then(|name| name.utf8_text(source).ok()) {
            uses.variables.entry(name).or_default().push(lines(method));
        }
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.csharp_variables(child, method, source, uses);
        }
    }

    // --- C, C++ ---------------------------------------------------------------

    fn c_name_uses<'t>(&self, node: Node<'t>, source: &'t [u8], uses: &mut Uses<'t>) {
        let mut value = |node: Option<Node<'t>>| {
            if let Some(node) = node {
                self.c_value(node, source, uses);
            }
        };
        match node.kind() {
            "argument_list" | "initializer_list" => {
                let cursor = &mut node.walk();
                node.named_children(cursor).for_each(|n| value(Some(n)));
            }
            "initializer_pair" | "init_declarator" => value(node.child_by_field_name("value")),
            "assignment_expression" => value(node.child_by_field_name("right")),
            "return_statement" => value(node.named_child(0)),
            "conditional_expression" => {
                value(node.child_by_field_name("consequence"));
                value(node.child_by_field_name("alternative"));
            }
            _ => {}
        }
    }

    fn c_value(&self, node: Node, source: &[u8], uses: &mut Uses) {
        let named = match node.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = node.named_child(0) {
                    self.c_value(inner, source, uses);
                }
                return;
            }
            "cast_expression" => {
                if let Some(inner) = node.child_by_field_name("value") {
                    self.c_value(inner, source, uses);
                }
                return;
            }
            // `&save`
            "pointer_expression" => {
                let is_address = is_a(node.child_by_field_name("operator"), "&");
                if let Some(inner) = node.child_by_field_name("argument").filter(|_| is_address) {
                    self.c_value(inner, source, uses);
                }
                return;
            }
            "identifier" => {
                let name = self.node_text(node, source).to_string();
                (name, None, CallForm::Unknown)
            }
            // `Store::save`
            "qualified_identifier" => {
                let (Some(scope), Some(name)) = (
                    node.child_by_field_name("scope"),
                    node.child_by_field_name("name"),
                ) else {
                    return;
                };
                if name.kind() != "identifier" {
                    return;
                }
                let class = ExpressionStep::Ident(self.node_text(scope, source).to_string());
                Self::member(vec![class], self.node_text(name, source), CallForm::Unknown)
            }
            _ => return,
        };
        self.note_use(node, node, named, How::Value, source, uses);
    }

    /// The parameters and variables of the C function `function`, below
    /// `node`.
    fn c_variables<'t>(
        &self,
        node: Node<'t>,
        function: Node,
        source: &'t [u8],
        uses: &mut Uses<'t>,
    ) {
        if matches!(
            node.kind(),
            "parameter_declaration"
                | "optional_parameter_declaration"
                | "declaration"
                | "for_range_loop"
        ) {
            let cursor = &mut node.walk();
            for declarator in node.children_by_field_name("declarator", cursor) {
                if let Some(name) = declared_name(declarator) {
                    if let Ok(name) = name.utf8_text(source) {
                        uses.variables
                            .entry(name)
                            .or_default()
                            .push(lines(function));
                    }
                }
            }
        }
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.c_variables(child, function, source, uses);
        }
    }

    // --- PHP ------------------------------------------------------------------

    fn php_name_uses(&self, node: Node, source: &[u8], uses: &mut Uses) {
        let text = |node: Node| self.node_text(node, source).to_string();
        // A class as the code names it: `Store`, `self`, `static`.
        let class = |node: Node| {
            let name = text(node);
            let short = name.rsplit('\\').next().unwrap_or(&name);
            match short {
                "self" | "static" => ExpressionStep::This,
                _ => ExpressionStep::Ident(short.to_string()),
            }
        };
        let named = match node.kind() {
            // `save(...)`, `$this->save(...)`, `Store::save(...)`
            "variadic_placeholder" => {
                let Some(call) = node.parent().and_then(|arguments| arguments.parent()) else {
                    return;
                };
                let name = |field| {
                    call.child_by_field_name(field)
                        .filter(|n| is_a(Some(*n), "name"))
                };
                match call.kind() {
                    "function_call_expression" => {
                        name("function").map(|name| (text(name), None, CallForm::Unknown))
                    }
                    "member_call_expression" => {
                        let on_this = call
                            .child_by_field_name("object")
                            .is_some_and(|object| text(object) == "$this");
                        name("name").filter(|_| on_this).map(|name| {
                            Self::member(vec![ExpressionStep::This], &text(name), CallForm::Unknown)
                        })
                    }
                    "scoped_call_expression" => {
                        let scope = call.child_by_field_name("scope");
                        scope.zip(name("name")).map(|(scope, name)| {
                            Self::member(vec![class(scope)], &text(name), CallForm::Unknown)
                        })
                    }
                    _ => None,
                }
            }
            // `[$this, 'save']`, `[Store::class, 'save']`
            "array_creation_expression" => {
                let parts: Vec<Node> = node.named_children(&mut node.walk()).collect();
                let [target, method] = parts.as_slice() else {
                    return;
                };
                let (Some(target), Some(method)) = (target.named_child(0), method.named_child(0))
                else {
                    return;
                };
                let step = match target.kind() {
                    "variable_name" if text(target) == "$this" => Some(ExpressionStep::This),
                    "class_constant_access_expression"
                        if target.named_child(1).is_some_and(|c| text(c) == "class") =>
                    {
                        target.named_child(0).map(class)
                    }
                    _ => None,
                };
                step.zip(self.php_string(method, source))
                    .map(|(step, name)| Self::member(vec![step], &name, CallForm::Unknown))
            }
            "string" | "encapsed_string" => {
                let Some(content) = self.php_string(node, source) else {
                    return;
                };
                // `usort($users, 'by_name')`; elsewhere it is only text.
                let call = node
                    .parent()
                    .filter(|argument| argument.kind() == "argument")
                    .and_then(|argument| argument.parent()?.parent());
                let calls_by_name = call
                    .and_then(|call| call.child_by_field_name("function"))
                    .is_some_and(|f| PHP_CALLS_BY_NAME.contains(&text(f).as_str()));
                if !calls_by_name {
                    return;
                }
                match content.split_once("::") {
                    // `'Store::save'`
                    Some((class, method)) if is_word(method) => {
                        let class = class.rsplit('\\').next().unwrap_or(class).to_string();
                        is_word(&class).then(|| {
                            let class = vec![ExpressionStep::Ident(class)];
                            Self::member(class, method, CallForm::Unknown)
                        })
                    }
                    Some(_) => None,
                    None => is_word(&content).then_some((content, None, CallForm::Unknown)),
                }
            }
            _ => return,
        };
        if let Some(named) = named {
            self.note_use(node, node, named, How::Value, source, uses);
        }
    }

    /// The text of a PHP string without variables in it.
    fn php_string(&self, node: Node, source: &[u8]) -> Option<String> {
        let is_string = matches!(node.kind(), "string" | "encapsed_string");
        let content = node.named_child(0).filter(|content| {
            is_string && node.named_child_count() == 1 && content.kind() == "string_content"
        })?;
        Some(self.node_text(content, source).to_string())
    }

    // --- Ruby -------------------------------------------------------------------

    fn ruby_name_uses(&self, node: Node, source: &[u8], uses: &mut Uses) {
        if node.kind() != "call" {
            return;
        }
        let (Some(method), Some(arguments)) = (
            node.child_by_field_name("method"),
            node.child_by_field_name("arguments"),
        ) else {
            return;
        };
        let on_self = node
            .child_by_field_name("receiver")
            .is_none_or(|receiver| receiver.kind() == "self");
        if !on_self {
            return;
        }
        let method = self.node_text(method, source);
        let is_callback = is_a(node.parent(), "body_statement")
            && is_a(node.parent().and_then(|body| body.parent()), "class")
            && ruby_calls_back(method);
        if method != "method" && !is_callback {
            return;
        }
        let cursor = &mut arguments.walk();
        for argument in arguments.named_children(cursor) {
            let symbol = match argument.kind() {
                "simple_symbol" => Some(argument),
                // `rescue_from NotFound, with: :not_found`, `if: :active?`
                "pair" => {
                    let key = argument.child_by_field_name("key");
                    let names_method = key.is_some_and(|key| {
                        matches!(
                            self.node_text(key, source).trim_end_matches(':'),
                            "with" | "if" | "unless"
                        )
                    });
                    argument
                        .child_by_field_name("value")
                        .filter(|value| names_method && value.kind() == "simple_symbol")
                }
                _ => None,
            };
            if let Some(symbol) = symbol {
                let name = self.node_text(symbol, source).trim_start_matches(':');
                let named = Self::member(vec![ExpressionStep::This], name, CallForm::Unknown);
                self.note_use(symbol, symbol, named, How::Value, source, uses);
            }
        }
    }
}

/// The class or class member that a TypeScript decorator stands before.
fn ts_decorated(decorator: Node) -> Option<Node> {
    let parent = decorator.parent()?;
    match parent.kind() {
        "class_body" => {
            std::iter::successors(decorator.next_named_sibling(), Node::next_named_sibling)
                .find(|sibling| !matches!(sibling.kind(), "decorator" | "comment"))
        }
        "export_statement" => parent.child_by_field_name("declaration"),
        _ => Some(parent),
    }
}

/// Whether a class method of Ruby on Rails calls the methods it is given:
/// `before_action`, `after_save`, `validate`, `rescue_from`.
fn ruby_calls_back(method: &str) -> bool {
    matches!(
        method,
        "validate" | "validates" | "helper_method" | "rescue_from" | "set_callback"
    ) || [
        "before_",
        "after_",
        "around_",
        "prepend_before_",
        "append_before_",
    ]
    .iter()
    .any(|prefix| method.starts_with(prefix))
}

/// The identifier that a C declarator (`*name`, `name[4]`, `name = 1`)
/// declares.
fn declared_name(declarator: Node) -> Option<Node> {
    match declarator.kind() {
        "identifier" => Some(declarator),
        _ => declarator
            .child_by_field_name("declarator")
            .or_else(|| declarator.named_child(0))
            .and_then(declared_name),
    }
}

/// The first and last line of `node`, from 1.
fn lines(node: Node) -> (u32, u32) {
    (
        node.start_position().row as u32 + 1,
        node.end_position().row as u32 + 1,
    )
}

fn is_a(node: Option<Node>, kind: &str) -> bool {
    node.is_some_and(|node| node.kind() == kind)
}

/// Whether a call names its target alone, `run()` and not `tasks.run()`, read
/// from the `lines` of the file: some languages' calls do not record it, and
/// with a receiver their name does not say which function is meant.
pub(super) fn has_no_receiver(call: &CallReference, lines: &[&[u8]]) -> bool {
    // Lua's functions have the table in their name, like the calls: `M.setup`.
    let mut words = call.callee_name.split(['.', ':']);
    if words.clone().count() > 1 && words.all(is_word) {
        return true;
    }
    let before = call.name_at.and_then(|at| {
        let line = lines.get((at.line as usize).checked_sub(1)?)?;
        line.get(..at.column as usize)
    });
    before.is_some_and(|before| {
        let is_member = before.ends_with(b".") && !before.ends_with(b"..");
        !is_member && !before.ends_with(b":") && !before.ends_with(b"->")
    })
}

fn is_word(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The uses in `source`, as `how receiver.name:line`.
    fn uses(lang: SourceLanguage, source: &str) -> Vec<String> {
        let parsed = SourceParser::new(lang).unwrap().parse(source).unwrap();
        let mut uses: Vec<String> = parsed
            .name_uses
            .iter()
            .filter(|used| !matches!(used.how, How::TopLevel | How::Route | How::Event))
            .map(|used| {
                let name = &used.name;
                let mut path = Vec::new();
                for step in name.chain.iter().flatten() {
                    match step {
                        ExpressionStep::Ident(s) | ExpressionStep::Field(s) => {
                            path.push(s.as_str())
                        }
                        ExpressionStep::Path(names) => {
                            path.extend(names.iter().map(String::as_str))
                        }
                        ExpressionStep::This => path.push("this"),
                        ExpressionStep::Call => {}
                        other => panic!("{other:?}"),
                    }
                }
                if path.is_empty() {
                    path.push(&name.callee_name);
                }
                format!("{} {}:{}", used.how.label(), path.join("."), name.line)
            })
            .collect();
        uses.dedup();
        uses
    }

    #[test]
    fn typescript_values_components_and_decorators() {
        let source = r#"
function setup(bus: Bus, given: () => void) {
  bus.on("saved", notify);
  bus.on("left", given);
  bus.on("gone", this.forget.bind(this));
  const table = { load, save: store.save, run: () => retry };
  return ready ? start : stop;
}
@Injectable()
export class Page {
  @Get(":id")
  show() {
    return <Layout.Main title="x" onClick={this.save}><UserCard /><div /></Layout.Main>;
  }
}
export default setup;
module.exports.setup = setup;
module.exports = { load, save: save, all: [load], run() { rows.map(render); } };
export default { start, stop };
"#;
        assert_eq!(
            uses(SourceLanguage::Tsx, source),
            [
                "value notify:3",
                "value this.forget:5",
                "value load:6",
                "value store.save:6",
                "value retry:6",
                "value start:7",
                "value stop:7",
                "decorator Injectable:10",
                "decorator Get:12",
                "component Layout.Main:13",
                "value this.save:13",
                "component UserCard:13",
                "value render:18",
            ]
        );
    }

    #[test]
    fn python_values_and_decorators() {
        let source = r#"
@app.route("/")
@cached(60)
def index(key=default_key):
    rows = sorted(names, key=by_name)
    handlers = {"save": self.save, "load": tools.load}
    return first or second

class Report(Base):
    total = property(count)
"#;
        assert_eq!(
            uses(SourceLanguage::Python, source),
            [
                "decorator app.route:4",
                "decorator cached:4",
                "value default_key:4",
                "value names:5",
                "value by_name:5",
                "value this.save:6",
                "value tools.load:6",
                "value first:7",
                "value second:7",
                "value count:10",
            ]
        );
    }

    #[test]
    fn go_and_rust_values() {
        let go = r#"
package app

func (s *Server) routes(given http.Handler) {
	http.HandleFunc("/", s.index)
	http.Handle("/x", given)
	table := map[string]Handler{"save": save, "load": tools.Load}
	run(serve{Handler: check})
}
"#;
        assert_eq!(
            uses(SourceLanguage::Go, go),
            [
                "value s.index:5",
                "value save:7",
                "value tools.Load:7",
                "value check:8",
            ]
        );
        let rust = r#"
fn setup(given: fn()) {
    lines.map(parse).filter(Self::is_open).for_each(store::save::<User>);
    let table = [load, given, &retry];
    Router { index, fallback: missing }
}
"#;
        assert_eq!(
            uses(SourceLanguage::Rust, rust),
            [
                "value parse:3",
                "value Self.is_open:3",
                "value store.save:3",
                "value load:4",
                "value retry:4",
                "value index:5",
                "value missing:5",
            ]
        );
    }

    #[test]
    fn method_references_of_java_and_kotlin() {
        let java = r#"
class Jobs {
    void run(List<User> users) {
        users.stream().map(User::name).forEach(this::save);
        users.stream().map(Row::new);
    }
}
"#;
        assert_eq!(
            uses(SourceLanguage::Java, java),
            ["value User.name:4", "value this.save:4", "value Row:5"]
        );
        let kotlin = r#"
fun run(users: List<User>) {
    users.map(::parse).map(this::save).map(User::name)
    log(User::class)
}
"#;
        assert_eq!(
            uses(SourceLanguage::Kotlin, kotlin),
            ["value parse:3", "value this.save:3", "value User.name:3"]
        );
    }

    #[test]
    fn method_groups_of_csharp_and_function_names_of_c() {
        let csharp = r#"
class Page {
    void Load(Func<int> given) {
        rows.Select(Parse).Where(this.IsOpen).Select(given);
        button.Click += OnClick;
        app.MapGet("/", Handlers.Show);
    }
    [MemberData(nameof(Cases))]
    void Names(Type type) {
        log.Write(nameof(Parse));
        type.GetMethod(nameof(Handlers.Show));
    }
}
"#;
        assert_eq!(
            uses(SourceLanguage::CSharp, csharp),
            [
                "value Parse:4",
                "value this.IsOpen:4",
                "value OnClick:5",
                "value Handlers.Show:6",
                "value Cases:8",
                "value Handlers.Show:11",
            ]
        );
        let c = r#"
static struct ops table = { .open = my_open, .read = &my_read };
void run(cmp_fn given) {
    int count = 0;
    qsort(rows, count, sizeof(int), by_name);
    qsort(rows, count, sizeof(int), given);
    handler = (handler_t)on_exit;
}
"#;
        assert_eq!(
            uses(SourceLanguage::C, c),
            [
                "value my_open:2",
                "value my_read:2",
                "value rows:5",
                "value by_name:5",
                "value rows:6",
                "value on_exit:7",
            ]
        );
    }

    #[test]
    fn callables_of_php_and_callbacks_of_ruby() {
        let php = r#"<?php
class Page {
    function run() {
        usort($rows, [$this, 'byName']);
        Route::get('/', [Home::class, 'show']);
        array_map('trim_all', $rows);
        $names = ['first', 'second'];
        $f = $this->save(...);
        $g = helper(...);
        $log->debug('App\Store::load');
        call_user_func('App\Store::load', 1);
    }
}
"#;
        assert_eq!(
            uses(SourceLanguage::Php, php),
            [
                "value this.byName:4",
                "value Home.show:5",
                "value trim_all:6",
                "value this.save:8",
                "value helper:9",
                "value Store.load:11",
            ]
        );
        let ruby = r#"
class PagesController < ApplicationController
  before_action :sign_in, only: [:show], unless: :public?
  rescue_from NotFound, with: :missing
  attr_reader :title
  def show
    rows.each(&method(:render_row))
  end
end
"#;
        assert_eq!(
            uses(SourceLanguage::Ruby, ruby),
            [
                "value this.sign_in:3",
                "value this.public?:3",
                "value this.missing:4",
                "value this.render_row:7",
            ]
        );
    }

    #[test]
    fn a_call_outside_every_function_is_a_use() {
        let source = r#"
import { parse } from "./parse";
it("parses", () => { expect(parse("x")).toBe(1); });
function helper() { parse("y"); }
"#;
        let parsed = SourceParser::new(SourceLanguage::TypeScript)
            .unwrap()
            .parse(source)
            .unwrap();
        let named = |calls: Vec<&CallReference>| -> Vec<String> {
            let name = |call: &&CallReference| format!("{}:{}", call.callee_name, call.line);
            calls.iter().map(name).collect()
        };
        assert_eq!(named(parsed.calls.iter().collect()), ["parse:4"]);
        let outside = parsed
            .name_uses
            .iter()
            .filter(|used| used.how == How::TopLevel);
        assert_eq!(
            named(outside.map(|used| &used.name).collect()),
            ["it:3", "toBe:3", "expect:3", "parse:3"]
        );
    }

    /// The build files of Gradle call `tasks.register(..)`; a function
    /// `register` of the project is something else.
    #[test]
    fn a_call_with_a_receiver_outside_every_function_needs_its_type() {
        let outside = |lang: SourceLanguage, source: &str| -> Vec<String> {
            let parsed = SourceParser::new(lang).unwrap().parse(source).unwrap();
            let calls = parsed.name_uses.iter();
            calls
                .filter(|used| used.how == How::TopLevel)
                .map(|used| format!("{}:{}", used.name.callee_name, used.name.line))
                .collect()
        };
        let gradle = r#"
tasks.register<JavaExec>("run") { }
tasks
    .register("runWithDocker")
val store = connect()
val rest = 0..count()
"#;
        assert_eq!(
            outside(SourceLanguage::Kotlin, gradle),
            ["connect:5", "count:6"]
        );
        assert_eq!(
            outside(
                SourceLanguage::Php,
                "<?php\nboot();\n$app->run();\nRoute::get('/');\n"
            ),
            ["boot:2"]
        );
        assert_eq!(
            outside(
                SourceLanguage::Swift,
                "let a = make()\nlet b = Store.make()\n"
            ),
            ["make:1"]
        );
        // A name of Lua has its table in it.
        assert_eq!(
            outside(
                SourceLanguage::Lua,
                "local M = {}\nM.setup()\nstart()\nM:stop()\n"
            ),
            ["M.setup:2", "start:3", "M:stop:4"]
        );
    }

    #[test]
    fn a_decorator_with_arguments_is_no_call_outside_a_function() {
        let source = "@cached(60)\ndef index():\n    pass\n\nmain()\n";
        let parsed = SourceParser::new(SourceLanguage::Python)
            .unwrap()
            .parse(source)
            .unwrap();
        let found: Vec<String> = parsed
            .name_uses
            .iter()
            .map(|used| format!("{} {}", used.how.label(), used.name.callee_name))
            .collect();
        assert_eq!(found, ["decorator cached", "top-level main"]);
    }
}
