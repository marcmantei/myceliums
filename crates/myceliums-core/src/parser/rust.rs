//! Rust extraction.

use super::common::name_position;
use super::{
    classify, siblings_before, BindingValue, CallForm, CallReference, DeclaredTypes,
    ExpressionStep, ImportInfo, ParsedSymbol, SourceParser, TypeBinding,
};
use myceliums_storage::{SymbolKind, SymbolMetadata, Visibility};
use std::collections::HashSet;
use tree_sitter::Node;

/// Item kinds an attribute such as `#[cfg(test)]` can be written on.
const RUST_ITEMS: [&str; 12] = [
    "function_item",
    "function_signature_item",
    "struct_item",
    "enum_item",
    "trait_item",
    "impl_item",
    "mod_item",
    "const_item",
    "static_item",
    "type_item",
    "macro_definition",
    "union_item",
];

impl SourceParser {
    // --- Rust ---

    pub(super) fn extract_rust_symbols(
        &self,
        node: Node,
        source: &[u8],
        symbols: &mut Vec<ParsedSymbol>,
        parent: Option<&str>,
    ) {
        // An item compiled for tests only — `#[cfg(test)]` on a module,
        // function, `impl`, type or constant — is test code, and so is
        // everything extracted from inside it (#146).
        let first = symbols.len();
        self.extract_rust_item(node, source, symbols, parent);
        if RUST_ITEMS.contains(&node.kind())
            && symbols.len() > first
            && self
                .rust_attributes(node, source)
                .iter()
                .any(|a| classify::is_rust_cfg_test(a))
        {
            for symbol in &mut symbols[first..] {
                symbol
                    .metadata
                    .get_or_insert_with(SymbolMetadata::default)
                    .test = true;
            }
        }
    }

    fn extract_rust_item(
        &self,
        node: Node,
        source: &[u8],
        symbols: &mut Vec<ParsedSymbol>,
        parent: Option<&str>,
    ) {
        let kind = node.kind();
        match kind {
            "function_item" | "function_signature_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.node_text(name_node, source).to_string();
                    let sym_kind = if parent.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    symbols.push(ParsedSymbol {
                        name,
                        kind: sym_kind,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            "struct_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.node_text(name_node, source).to_string();
                    symbols.push(ParsedSymbol {
                        name,
                        kind: SymbolKind::Class,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            "enum_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    symbols.push(ParsedSymbol {
                        name: self.node_text(name_node, source).to_string(),
                        kind: SymbolKind::Enum,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            "trait_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.node_text(name_node, source).to_string();
                    symbols.push(ParsedSymbol {
                        name: name.clone(),
                        kind: SymbolKind::Interface,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                    // Recurse into trait body for method signatures
                    if let Some(body) = node.child_by_field_name("body") {
                        self.extract_rust_symbols(body, source, symbols, Some(&name));
                        return;
                    }
                }
            }
            "impl_item" => {
                // Extract the type name from the impl block
                let type_name = self.extract_rust_impl_type_name(node, source);
                if let Some(ref type_name) = type_name {
                    // Recurse into impl body with the type name as parent
                    if let Some(body) = node.child_by_field_name("body") {
                        self.extract_rust_symbols(body, source, symbols, Some(type_name));
                        return;
                    }
                }
            }
            "mod_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    symbols.push(ParsedSymbol {
                        name: self.node_text(name_node, source).to_string(),
                        kind: SymbolKind::Module,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            "const_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    symbols.push(ParsedSymbol {
                        name: self.node_text(name_node, source).to_string(),
                        kind: SymbolKind::Constant,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            "static_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    symbols.push(ParsedSymbol {
                        name: self.node_text(name_node, source).to_string(),
                        kind: SymbolKind::Variable,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            "type_item" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    symbols.push(ParsedSymbol {
                        name: self.node_text(name_node, source).to_string(),
                        kind: SymbolKind::TypeAlias,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            "macro_definition" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    symbols.push(ParsedSymbol {
                        name: self.node_text(name_node, source).to_string(),
                        kind: SymbolKind::Function,
                        start_line: node.start_position().row as u32 + 1,
                        end_line: node.end_position().row as u32 + 1,
                        signature: self.extract_rust_signature(node, source),
                        content: self.node_text(node, source).to_string(),
                        parent_name: parent.map(|s| s.to_string()),
                        metadata: self.extract_rust_metadata(node, source),
                    });
                }
            }
            _ => {}
        }

        // Default: recurse into children
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.extract_rust_symbols(child, source, symbols, parent);
        }
    }

    /// `impl Trait for Type`: the trait is a base of `Type`, which may be
    /// declared in another file (#139). A method a type gets from a trait
    /// (a default method) is then found through it.
    pub(super) fn extract_rust_trait_impls(
        &self,
        node: Node,
        source: &[u8],
        out: &mut Vec<DeclaredTypes>,
    ) {
        if node.kind() == "impl_item" {
            let ty = self.extract_rust_impl_type_name(node, source);
            let trait_node = node.child_by_field_name("trait");
            if let (Some(ty), Some(trait_node)) = (ty, trait_node) {
                let base = self.node_text(trait_node, source);
                out.push(DeclaredTypes {
                    name: ty,
                    line: node.start_position().row as u32 + 1,
                    return_type: None,
                    bases: vec![base.split('<').next().unwrap_or(base).trim().to_string()],
                    elsewhere: true,
                });
            }
        }
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.extract_rust_trait_impls(child, source, out);
        }
    }

    /// Extract the type name from an impl block.
    /// Handles both `impl Type` and `impl Trait for Type`.
    fn extract_rust_impl_type_name(&self, node: Node, source: &[u8]) -> Option<String> {
        if let Some(type_node) = node.child_by_field_name("type") {
            let text = self.node_text(type_node, source);
            // Strip generic parameters if present (e.g., `Server<T>` -> `Server`)
            let name = text.split('<').next().unwrap_or(text).trim();
            Some(name.to_string())
        } else {
            None
        }
    }

    fn extract_rust_signature(&self, node: Node, source: &[u8]) -> String {
        let text = self.node_text(node, source);
        // For Rust, the signature is everything before the opening brace
        if let Some(pos) = text.find('{') {
            text[..pos].trim().to_string()
        } else {
            // For items without a body (e.g., trait method signatures ending with `;`)
            text.lines().next().unwrap_or("").trim().to_string()
        }
    }

    pub(super) fn extract_rust_calls(
        &self,
        node: Node,
        source: &[u8],
        calls: &mut Vec<CallReference>,
        current_fn: Option<&str>,
    ) {
        let kind = node.kind();

        // Track current function scope
        let fn_name = if kind == "function_item" {
            node.child_by_field_name("name")
                .map(|n| self.node_text(n, source).to_string())
        } else {
            None
        };

        let scope = fn_name.as_deref().or(current_fn);

        match kind {
            "call_expression" => {
                if let (Some(func_node), Some(caller)) =
                    (node.child_by_field_name("function"), scope)
                {
                    // `foo::<T>()`, `x.foo::<T>()`: the turbofish is noise here.
                    let func_node = match func_node.kind() {
                        "generic_function" => func_node
                            .child_by_field_name("function")
                            .unwrap_or(func_node),
                        _ => func_node,
                    };
                    let (callee, chain, form) = match func_node.kind() {
                        "identifier" => (
                            self.node_text(func_node, source).to_string(),
                            None,
                            CallForm::Bare,
                        ),
                        // `Type::new()`, `module::f()`, `Self::f()`: the path
                        // before the name is the receiver.
                        "scoped_identifier" => {
                            let mut steps = self.rust_path_steps(func_node, source);
                            let name = match steps.pop() {
                                Some(ExpressionStep::Field(name) | ExpressionStep::Ident(name)) => {
                                    name
                                }
                                _ => self.node_text(func_node, source).to_string(),
                            };
                            if steps.is_empty() {
                                (name, None, CallForm::Bare)
                            } else {
                                steps.push(ExpressionStep::Field(name.clone()));
                                steps.push(ExpressionStep::Call);
                                (name, Some(steps), CallForm::Member)
                            }
                        }
                        // `self.method()`, `value.method()`
                        "field_expression" => {
                            let chain = self.build_rust_chain(func_node, source);
                            let name = if let Some(field) = func_node.child_by_field_name("field") {
                                self.node_text(field, source).to_string()
                            } else {
                                self.node_text(func_node, source).to_string()
                            };
                            (name, chain, CallForm::Member)
                        }
                        _ => (
                            self.node_text(func_node, source).to_string(),
                            None,
                            CallForm::Unknown,
                        ),
                    };
                    calls.push(CallReference {
                        name_at: name_position(func_node, &callee, source),
                        caller_name: caller.to_string(),
                        callee_name: callee,
                        line: node.start_position().row as u32 + 1,
                        chain,
                        file: None,
                        form,
                        arg_count: node
                            .child_by_field_name("arguments")
                            .map(|args| args.named_child_count() as u32),
                    });
                }
            }
            "macro_invocation" => {
                // e.g., `println!("hello")`, `store::check!(1, 2)`
                if let (Some(macro_node), Some(caller)) = (node.child_by_field_name("macro"), scope)
                {
                    let macro_name = match macro_node.child_by_field_name("name") {
                        Some(name) => self.node_text(name, source),
                        None => self.node_text(macro_node, source),
                    };
                    let mut chain = self.rust_path_steps(macro_node, source);
                    chain.push(ExpressionStep::Call);
                    calls.push(CallReference {
                        name_at: name_position(macro_node, macro_name, source),
                        caller_name: caller.to_string(),
                        callee_name: macro_name.to_string(),
                        line: node.start_position().row as u32 + 1,
                        chain: (chain.len() > 2).then_some(chain),
                        file: None,
                        form: CallForm::Macro,
                        arg_count: None,
                    });
                    // The arguments of a macro are an unparsed token tree:
                    // `println!("{}", run(&argv))` still calls `run`.
                    if let Some(tree) = self.find_child_by_kind(node, "token_tree") {
                        let first = calls.len();
                        self.extract_rust_token_tree_calls(tree, source, calls, caller);
                        // `delegate!(self.poll(cx))` in `poll` calls the `poll` of
                        // whatever the macro puts for `self`.
                        if !EXPRESSION_MACROS.contains(&macro_name) {
                            let of_macro = calls.split_off(first).into_iter();
                            calls.extend(of_macro.filter(|call| !is_call_of_itself(call, caller)));
                        }
                    }
                }
            }
            _ => {}
        }

        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.extract_rust_calls(child, source, calls, scope);
        }
    }

    /// Parameters, `let` bindings and struct fields with their declared
    /// types or initialisers (#139). `scope`: the lines of the function or the
    /// inline module `node` is in.
    pub(super) fn extract_rust_bindings(
        &self,
        node: Node,
        source: &[u8],
        out: &mut Vec<TypeBinding>,
        scope: RustScope,
    ) {
        let scope = match node.kind() {
            "block" | "while_expression" | "for_expression" | "match_arm" => {
                RustScope::Function(lines(node))
            }
            // What `if let` binds ends before the `else`.
            "if_expression" => {
                let then = node.child_by_field_name("consequence").unwrap_or(node);
                RustScope::Function((lines(node).0, lines(then).1))
            }
            _ => scope,
        };
        let local_scope = |n: Node| match scope {
            RustScope::Function((_, end)) => (lines(n).0, end),
            RustScope::Module(lines) => lines,
        };
        let text = |n: Node| self.node_text(n, source).to_string();
        let type_parameters = self.extract_rust_type_parameters(node, source, out);
        match node.kind() {
            // `static REGISTRY: Registry = ...;`, `const LIMIT: usize = 3;`
            "static_item" | "const_item" => {
                if let (Some(name), Some(ty)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("type"),
                ) {
                    out.push(TypeBinding {
                        name: text(name),
                        owner: None,
                        scope: local_scope(node),
                        value: BindingValue::Type(text(ty)),
                    });
                }
            }
            "struct_item" => {
                let name = node.child_by_field_name("name").map(text);
                let body = node.child_by_field_name("body");
                if let (Some(name), Some(body)) = (name, body) {
                    let fields = self.rust_declared_fields(body, source);
                    out.extend(fields.into_iter().map(|(field, ty)| TypeBinding {
                        name: field,
                        owner: Some(name.clone()),
                        scope: lines(node),
                        value: BindingValue::Type(ty),
                    }));
                }
                return;
            }
            // `Shape::Circle(1)` and `Shape::Empty` are a `Shape`. The first has
            // the field `Circle.0`.
            "enum_item" => {
                let name = node.child_by_field_name("name").map(text);
                let body = node.child_by_field_name("body");
                if let (Some(name), Some(body)) = (name, body) {
                    let mut declare = |field, ty| {
                        out.push(TypeBinding {
                            name: field,
                            owner: Some(name.clone()),
                            scope: lines(node),
                            value: BindingValue::Type(ty),
                        })
                    };
                    let cursor = &mut body.walk();
                    for child in body.named_children(cursor) {
                        let Some(variant) = child.child_by_field_name("name").map(text) else {
                            continue;
                        };
                        if let Some(body) = child.child_by_field_name("body") {
                            for (field, ty) in self.rust_declared_fields(body, source) {
                                declare(format!("{variant}.{field}"), ty);
                            }
                        }
                        declare(variant, name.clone());
                    }
                }
                return;
            }
            // A `const LIMIT` in it is `Self::LIMIT`, not a name of the module.
            "impl_item" | "trait_item" => {
                if let Some(body) = node.child_by_field_name("body") {
                    let cursor = &mut body.walk();
                    for child in body.named_children(cursor) {
                        if child.kind() != "const_item" {
                            self.extract_rust_where(child, &type_parameters, source, out);
                            self.extract_rust_bindings(child, source, out, scope);
                        }
                    }
                }
                return;
            }
            "function_item" | "closure_expression" => {
                let span = lines(node);
                if let Some(params) = node.child_by_field_name("parameters") {
                    let cursor = &mut params.walk();
                    for param in params.named_children(cursor) {
                        match param.kind() {
                            "parameter" => {
                                let ty = param.child_by_field_name("type").map(text);
                                if let Some(pattern) = param.child_by_field_name("pattern") {
                                    match (rust_pattern_name(pattern, source), ty) {
                                        (Some(name), Some(ty)) => out.push(TypeBinding {
                                            name,
                                            owner: None,
                                            scope: span,
                                            value: BindingValue::Type(ty),
                                        }),
                                        _ => self.rust_unknown_names(pattern, source, span, out),
                                    }
                                }
                            }
                            "self_parameter" => {}
                            _ => self.rust_unknown_names(param, source, span, out),
                        }
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.extract_rust_bindings(body, source, out, RustScope::Function(span));
                }
                return;
            }
            "let_declaration" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let value = match (
                        node.child_by_field_name("type"),
                        node.child_by_field_name("value"),
                    ) {
                        (Some(ty), _) => BindingValue::Type(text(ty)),
                        (None, Some(value)) => self.rust_binding_value(value, source),
                        _ => BindingValue::Unknown,
                    };
                    let first = out.len();
                    match rust_pattern_name(pattern, source) {
                        Some(name) => out.push(TypeBinding {
                            name,
                            owner: None,
                            scope: local_scope(node),
                            value: value.clone(),
                        }),
                        None => {
                            // Nothing of `let (a, b): (A, B)` is read.
                            let taken = match &value {
                                BindingValue::Expr(steps) => Some(steps.as_slice()),
                                _ => None,
                            };
                            let scope = local_scope(node);
                            self.rust_pattern_names(pattern, source, scope, taken, out)
                        }
                    }
                    self.begin_after_value(node, source, &mut out[first..]);
                }
            }
            "mod_item" => {
                if let Some(body) = node.child_by_field_name("body") {
                    self.extract_rust_bindings(body, source, out, RustScope::Module(lines(node)));
                }
                return;
            }
            "for_expression" | "let_condition" => {
                let pattern = node.child_by_field_name("pattern");
                let value = node.child_by_field_name("value");
                if let (Some(pattern), Some(value)) = (pattern, value) {
                    let first = out.len();
                    let mut taken = self.rust_value_steps(value, source);
                    if node.kind() == "for_expression" {
                        taken.iter_mut().for_each(|s| s.push(ExpressionStep::Item));
                    }
                    let scope = local_scope(node);
                    self.rust_pattern_names(pattern, source, scope, taken.as_deref(), out);
                    self.begin_after_value(node, source, &mut out[first..]);
                }
            }
            // The `value` of an arm is what it does, that of the `match` is what
            // the patterns of all arms take apart.
            "match_expression" => {
                let value = node.child_by_field_name("value");
                let taken = value.and_then(|value| self.rust_value_steps(value, source));
                if let Some(body) = node.child_by_field_name("body") {
                    let cursor = &mut body.walk();
                    for arm in body.named_children(cursor) {
                        if let Some(pattern) = arm.child_by_field_name("pattern") {
                            let scope = lines(arm);
                            self.rust_pattern_names(pattern, source, scope, taken.as_deref(), out);
                        }
                    }
                }
            }
            _ => {}
        }
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.extract_rust_bindings(child, source, out, scope);
        }
    }

    /// The fields that a struct or a variant declares, by their name or their
    /// position, and their types.
    fn rust_declared_fields(&self, body: Node, source: &[u8]) -> Vec<(String, String)> {
        let text = |n: Node| self.node_text(n, source).to_string();
        let cursor = &mut body.walk();
        if body.kind() == "ordered_field_declaration_list" {
            let types = body.children_by_field_name("type", cursor).enumerate();
            return types.map(|(i, ty)| (i.to_string(), text(ty))).collect();
        }
        let fields = body.named_children(cursor);
        let named = fields.filter_map(|field| {
            let name = field.child_by_field_name("name")?;
            Some((text(name), text(field.child_by_field_name("type")?)))
        });
        named.collect()
    }

    /// The type parameters of an item, each with the traits that its `<…>` and
    /// its `where` ask for. Returns their names.
    fn extract_rust_type_parameters<'s>(
        &self,
        item: Node<'s>,
        source: &'s [u8],
        out: &mut Vec<TypeBinding>,
    ) -> Vec<&'s str> {
        let mut names = Vec::new();
        if !matches!(
            item.kind(),
            "enum_item"
                | "function_item"
                | "function_signature_item"
                | "impl_item"
                | "struct_item"
                | "trait_item"
        ) {
            return names;
        }
        let Some(parameters) = item.child_by_field_name("type_parameters") else {
            return names;
        };
        let cursor = &mut parameters.walk();
        for parameter in parameters.named_children(cursor) {
            let name = parameter.child_by_field_name("name");
            if let ("type_parameter", Some(name)) = (parameter.kind(), name) {
                names.push(self.node_text(name, source));
                out.push(self.rust_type_parameter(item, name, parameter, source));
            }
        }
        self.extract_rust_where(item, &names, source, out);
        names
    }

    /// What the `where` of `item` asks of the type parameters `names`: its own,
    /// or for a method those of the `impl`.
    fn extract_rust_where(
        &self,
        item: Node,
        names: &[&str],
        source: &[u8],
        out: &mut Vec<TypeBinding>,
    ) {
        if names.is_empty() {
            return;
        }
        let Some(clause) = self.find_child_by_kind(item, "where_clause") else {
            return;
        };
        let cursor = &mut clause.walk();
        for predicate in clause.named_children(cursor) {
            if let Some(name) = predicate.child_by_field_name("left") {
                if names.contains(&self.node_text(name, source)) {
                    out.push(self.rust_type_parameter(item, name, predicate, source));
                }
            }
        }
    }

    /// `name` with the `bounds` that `declaration` (`S: Store + Send`) gives it.
    fn rust_type_parameter(
        &self,
        item: Node,
        name: Node,
        declaration: Node,
        source: &[u8],
    ) -> TypeBinding {
        let bounds = declaration.child_by_field_name("bounds");
        let bounds = bounds.map_or("", |bounds| self.node_text(bounds, source));
        TypeBinding {
            name: self.node_text(name, source).to_string(),
            owner: None,
            scope: lines(item),
            value: BindingValue::TypeParameter(bounds.trim_start_matches(':').trim().to_string()),
        }
    }

    /// `let line = line.trim();`: in the value the name still means the variable
    /// before, so the new one begins with the next line.
    fn begin_after_value(&self, node: Node, source: &[u8], bindings: &mut [TypeBinding]) {
        let Some(value) = node.child_by_field_name("value") else {
            return;
        };
        let mut names = HashSet::new();
        if !bindings.is_empty() {
            self.collect_rust_names(value, source, &mut names);
        }
        for binding in bindings {
            if names.contains(binding.name.as_str()) {
                binding.scope.0 = lines(value).1 + 1;
            }
        }
    }

    /// The names of variables and functions in `node`.
    fn collect_rust_names<'s>(&self, node: Node<'s>, source: &'s [u8], out: &mut HashSet<&'s str>) {
        if node.kind() == "identifier" {
            out.insert(self.node_text(node, source));
        }
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.collect_rust_names(child, source, out);
        }
    }

    /// Every name a pattern binds, of unknown type.
    fn rust_unknown_names(
        &self,
        pattern: Node,
        source: &[u8],
        scope: (u32, u32),
        out: &mut Vec<TypeBinding>,
    ) {
        self.rust_pattern_names(pattern, source, scope, None, out)
    }

    /// Every name a pattern binds. `taken`: the value that it takes apart, if
    /// that is known.
    fn rust_pattern_names(
        &self,
        pattern: Node,
        source: &[u8],
        scope: (u32, u32),
        taken: Option<&[ExpressionStep]>,
        out: &mut Vec<TypeBinding>,
    ) {
        if pattern.kind() == "identifier" {
            let name = self.node_text(pattern, source);
            // `None` and `LIMIT` are no variables.
            let is_variable = !name.starts_with(char::is_uppercase);
            out.push(TypeBinding {
                name: name.to_string(),
                owner: None,
                scope,
                value: match taken.filter(|_| is_variable) {
                    Some(steps) => BindingValue::Expr(steps.to_vec()),
                    None => BindingValue::Unknown,
                },
            });
            return;
        }
        if matches!(
            pattern.kind(),
            "struct_pattern" | "tuple_pattern" | "tuple_struct_pattern"
        ) {
            return self.rust_part_names(pattern, source, scope, taken, out);
        }
        let taken = taken.filter(|_| {
            matches!(
                pattern.kind(),
                "captured_pattern"
                    | "match_pattern"
                    | "mut_pattern"
                    // `Ok(x) | Err(x)`: of one type
                    | "or_pattern"
                    | "ref_pattern"
                    | "reference_pattern"
            )
        });
        // The path of a tuple-struct or struct pattern names a type, and the
        // guard of a match arm (`Some(x) if is_open(x)`) uses names: neither
        // is a binding.
        let cursor = &mut pattern.walk();
        for (i, child) in pattern.children(cursor).enumerate() {
            if matches!(
                pattern.field_name_for_child(i as u32),
                Some("type" | "condition")
            ) {
                continue;
            }
            self.rust_pattern_names(child, source, scope, taken, out);
        }
    }

    /// The names in the parts of `Some(store)`, `Shelf { store, .. }` or
    /// `(name, store)`.
    fn rust_part_names(
        &self,
        pattern: Node,
        source: &[u8],
        scope: (u32, u32),
        taken: Option<&[ExpressionStep]>,
        out: &mut Vec<TypeBinding>,
    ) {
        let mut path = Vec::new();
        if let Some(ty) = pattern.child_by_field_name("type") {
            self.rust_path_segments(ty, source, &mut path);
        }
        let variant = path.last().cloned();
        // `Screen::List(list)` says itself what it takes apart.
        let of_path;
        let whole = match variant.as_deref() {
            None | Some("Some" | "Ok" | "Err") => taken,
            Some(_) => {
                of_path = [ExpressionStep::Path(path)];
                Some(of_path.as_slice())
            }
        };
        let part = |field: String| {
            let mut steps = whole?.to_vec();
            let variant = variant.clone();
            steps.push(ExpressionStep::Part { variant, field });
            Some(steps)
        };
        let mut is_counted = true;
        let mut position = 0;
        let cursor = &mut pattern.walk();
        for (i, child) in pattern.children(cursor).enumerate() {
            // `_` is no node that a name in it could come from, so the commas count.
            position += usize::from(child.kind() == ",");
            if !child.is_named() || pattern.field_name_for_child(i as u32) == Some("type") {
                continue;
            }
            if child.kind() == "field_pattern" {
                let Some(name) = child.child_by_field_name("name") else {
                    continue;
                };
                let field = self.node_text(name, source).to_string();
                match (child.child_by_field_name("pattern"), part(field.clone())) {
                    (Some(inner), taken) => {
                        self.rust_pattern_names(inner, source, scope, taken.as_deref(), out)
                    }
                    (None, taken) => out.push(TypeBinding {
                        name: field,
                        owner: None,
                        scope,
                        value: taken.map_or(BindingValue::Unknown, BindingValue::Expr),
                    }),
                }
                continue;
            }
            // After a `..` the position of a part is not known.
            is_counted &= child.kind() != "remaining_field_pattern";
            let taken = is_counted.then(|| position.to_string());
            let taken = taken.and_then(part);
            self.rust_pattern_names(child, source, scope, taken.as_deref(), out);
        }
    }

    /// The steps of a value that a pattern takes apart.
    fn rust_value_steps(&self, value: Node, source: &[u8]) -> Option<Vec<ExpressionStep>> {
        match self.rust_binding_value(value, source) {
            BindingValue::Expr(steps) => Some(steps),
            _ => None,
        }
    }

    /// What a `let` initialiser is, for a binding.
    fn rust_binding_value(&self, value: Node, source: &[u8]) -> BindingValue {
        match value.kind() {
            "call_expression"
            | "field_expression"
            | "identifier"
            | "scoped_identifier"
            | "struct_expression"
            | "reference_expression"
            | "try_expression"
            | "await_expression"
            | "parenthesized_expression"
            | "index_expression"
            | "string_literal"
            | "raw_string_literal"
            | "integer_literal"
            | "float_literal"
            | "boolean_literal"
            | "char_literal"
            | "array_expression"
            | "tuple_expression"
            | "macro_invocation"
            | "self" => {
                let mut steps = Vec::new();
                self.collect_rust_chain_steps(value, source, &mut steps);
                BindingValue::Expr(steps)
            }
            _ => BindingValue::Unknown,
        }
    }

    /// Calls written inside a macro's token tree: a name followed by a
    /// parenthesised token tree. A call with a receiver or a path counts when
    /// plain names spell it out (`store.count()`, `config::parse()`); where
    /// any other receiver starts (`rows[0].name()`) takes a parse to know.
    fn extract_rust_token_tree_calls(
        &self,
        tree: Node,
        source: &[u8],
        calls: &mut Vec<CallReference>,
        caller: &str,
    ) {
        let cursor = &mut tree.walk();
        let tokens: Vec<Node> = tree.children(cursor).collect();
        for (i, token) in tokens.iter().enumerate() {
            if token.kind() != "token_tree" {
                continue;
            }
            let is_call = self.node_text(*token, source).starts_with('(');
            let callee = is_call.then(|| self.rust_token_path(&tokens[..i], source));
            if let Some(mut steps) = callee.flatten() {
                let name = tokens[i - 1];
                let callee_name = self.node_text(name, source).to_string();
                let is_bare = steps.len() == 1;
                steps.push(ExpressionStep::Call);
                calls.push(CallReference {
                    name_at: name_position(name, &callee_name, source),
                    caller_name: caller.to_string(),
                    callee_name,
                    line: name.start_position().row as u32 + 1,
                    chain: (!is_bare).then_some(steps),
                    file: None,
                    form: match is_bare {
                        true => CallForm::Bare,
                        false => CallForm::Member,
                    },
                    arg_count: None,
                });
            }
            self.extract_rust_token_tree_calls(*token, source, calls, caller);
        }
    }

    /// The names `tokens` end in, joined by `.` or `::`, as chain steps:
    /// `[Ident(store), Field(count)]`. `None` when they do not end in a name,
    /// or when something other than a name is joined to it.
    fn rust_token_path(&self, tokens: &[Node], source: &[u8]) -> Option<Vec<ExpressionStep>> {
        let text = |token: &Node| self.node_text(*token, source).to_string();
        let (mut name, mut before) = tokens.split_last()?;
        if name.kind() != "identifier" {
            return None;
        }
        // Both from the last name to the first.
        let (mut fields, mut path) = (Vec::new(), Vec::new());
        while let Some((joint, rest)) = before.split_last() {
            match self.node_text(*joint, source) {
                "::" => path.push(text(name)),
                "." if path.is_empty() => fields.push(text(name)),
                "." => return None,
                _ => break,
            }
            (name, before) = rest.split_last()?;
            if !matches!(name.kind(), "identifier" | "self" | "super" | "crate") {
                return None;
            }
        }
        let mut steps = match name.kind() {
            "self" if path.is_empty() => vec![ExpressionStep::This],
            _ => {
                path.push(text(name));
                path.reverse();
                path_steps(path)
            }
        };
        steps.extend(fields.into_iter().rev().map(ExpressionStep::Field));
        Some(steps)
    }

    /// `a::b::c` as chain steps `[Path([a, b]), Field(c)]`, `a` as `[Ident(a)]`;
    /// generic arguments (`Repo::<User>::new`) are dropped.
    pub(super) fn rust_path_steps(&self, node: Node, source: &[u8]) -> Vec<ExpressionStep> {
        let mut segments = Vec::new();
        self.rust_path_segments(node, source, &mut segments);
        path_steps(segments)
    }

    fn rust_path_segments(&self, node: Node, source: &[u8], segments: &mut Vec<String>) {
        match node.kind() {
            "scoped_identifier" | "scoped_type_identifier" => {
                match node.child_by_field_name("path") {
                    Some(path) => self.rust_path_segments(path, source, segments),
                    // `::store::open`: a crate, whatever the module declares.
                    None => segments.push(String::new()),
                }
                if let Some(name) = node.child_by_field_name("name") {
                    segments.push(self.node_text(name, source).to_string());
                }
            }
            "generic_type" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.rust_path_segments(ty, source, segments);
                }
            }
            "generic_function" => {
                if let Some(function) = node.child_by_field_name("function") {
                    self.rust_path_segments(function, source, segments);
                }
            }
            _ => segments.push(self.node_text(node, source).to_string()),
        }
    }

    /// Build an expression chain from a Rust `field_expression` node.
    fn build_rust_chain(&self, node: Node, source: &[u8]) -> Option<Vec<ExpressionStep>> {
        let mut steps = Vec::new();
        self.collect_rust_chain_steps(node, source, &mut steps);
        steps.push(ExpressionStep::Call);
        if steps.len() > 1 {
            Some(steps)
        } else {
            None
        }
    }

    pub(super) fn collect_rust_chain_steps(
        &self,
        node: Node,
        source: &[u8],
        steps: &mut Vec<ExpressionStep>,
    ) {
        match node.kind() {
            "field_expression" => {
                if let Some(obj) = node.child_by_field_name("value") {
                    self.collect_rust_chain_steps(obj, source, steps);
                }
                if let Some(field) = node.child_by_field_name("field") {
                    steps.push(ExpressionStep::Field(
                        self.node_text(field, source).to_string(),
                    ));
                }
            }
            "call_expression" => {
                let func = node.child_by_field_name("function");
                let arguments = node.child_by_field_name("arguments");
                let is_pointer = func.is_some_and(|func| {
                    let path = self.node_text(func, source);
                    POINTERS_TO.iter().any(|name| {
                        let place = path.strip_suffix(name);
                        place.is_some_and(|place| place.is_empty() || place.ends_with("::"))
                    })
                });
                // `Arc::new(store)` has the methods of `store`.
                if let Some(held) = arguments
                    .filter(|_| is_pointer)
                    .and_then(|a| a.named_child(0))
                {
                    return self.collect_rust_chain_steps(held, source, steps);
                }
                if let Some(func) = func {
                    self.collect_rust_chain_steps(func, source, steps);
                }
                steps.push(ExpressionStep::Call);
            }
            "scoped_identifier" | "scoped_type_identifier" | "generic_function" => {
                steps.extend(self.rust_path_steps(node, source))
            }
            "identifier" => {
                let text = self.node_text(node, source);
                if text == "self" {
                    steps.push(ExpressionStep::This);
                } else if text == "super" {
                    steps.push(ExpressionStep::Super);
                } else {
                    steps.push(ExpressionStep::Ident(text.to_string()));
                }
            }
            "self" => steps.push(ExpressionStep::This),
            "reference_expression"
            | "parenthesized_expression"
            | "try_expression"
            | "unary_expression"
            | "await_expression" => {
                let inner = node.child_by_field_name("value").or_else(|| {
                    node.named_child(node.named_child_count().saturating_sub(1) as u32)
                });
                match inner {
                    Some(inner) => self.collect_rust_chain_steps(inner, source, steps),
                    None => steps.push(ExpressionStep::Literal),
                }
                if node.kind() == "try_expression" {
                    steps.push(ExpressionStep::Try);
                }
            }
            "index_expression" => {
                if let Some(value) = node.named_child(0) {
                    self.collect_rust_chain_steps(value, source, steps);
                }
                steps.push(ExpressionStep::Index);
            }
            // `Foo { .. }` builds a Foo.
            "struct_expression" => {
                let mut segments = Vec::new();
                if let Some(name) = node.child_by_field_name("name") {
                    self.rust_path_segments(name, source, &mut segments);
                }
                steps.push(ExpressionStep::New(segments.join("::")));
            }
            "string_literal" | "raw_string_literal" | "integer_literal" | "float_literal"
            | "boolean_literal" | "char_literal" | "array_expression" | "tuple_expression"
            | "macro_invocation" | "range_expression" | "closure_expression" => {
                steps.push(ExpressionStep::Literal)
            }
            _ => {
                steps.push(ExpressionStep::Ident(
                    self.node_text(node, source).to_string(),
                ));
            }
        }
    }

    /// What `use`, `extern crate` and `mod store;` below `node` bind. `scope`:
    /// the lines they are visible in, of the inline module or the block that
    /// `node` is in.
    pub(super) fn extract_rust_imports(
        &self,
        node: Node,
        source: &[u8],
        imports: &mut Vec<ImportInfo>,
        scope: RustScope,
    ) {
        let first = imports.len();
        let mut inner = scope;
        match node.kind() {
            "use_declaration" => {
                // The use_declaration has an "argument" field containing the use tree
                if let Some(arg) = node.child_by_field_name("argument") {
                    self.extract_rust_use_tree(arg, source, imports, "");
                }
            }
            "extern_crate_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.node_text(name_node, source).to_string();
                    let alias = node
                        .child_by_field_name("alias")
                        .map(|a| self.node_text(a, source).to_string());
                    imports.push(ImportInfo {
                        local_name: alias.unwrap_or_else(|| name.clone()),
                        // The crate, whatever the module declares.
                        source_module: format!("::{name}"),
                        ..Default::default()
                    });
                }
            }
            "mod_item" if node.child_by_field_name("body").is_none() => {
                // `mod foo;` (no body) is a file-level import
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.node_text(name_node, source).to_string();
                    imports.push(ImportInfo {
                        local_name: name.clone(),
                        source_module: name,
                        ..Default::default()
                    });
                }
            }
            "mod_item" => inner = RustScope::Module(lines(node)),
            "block" => inner = RustScope::Function(lines(node)),
            _ => {}
        }
        if imports.len() > first {
            let scope = match scope {
                RustScope::Module(lines) => lines,
                // The line of the `{` has the signature too, which does not see
                // what the function imports.
                RustScope::Function((first, last)) => ((first + 1).min(lines(node).0), last),
            };
            let is_public = self
                .find_child_by_kind(node, "visibility_modifier")
                .is_some();
            for import in &mut imports[first..] {
                (import.scope, import.is_public) = (scope, is_public);
            }
            return;
        }

        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            self.extract_rust_imports(child, source, imports, inner);
        }
    }

    /// Recursively extract imports from a Rust use tree.
    /// `prefix` accumulates the path prefix (e.g., "std::io").
    fn extract_rust_use_tree(
        &self,
        node: Node,
        source: &[u8],
        imports: &mut Vec<ImportInfo>,
        prefix: &str,
    ) {
        match node.kind() {
            "scoped_use_list" => {
                // e.g., `std::{io, fs}` or `std::io::{Read, Write}`
                // The scoped_use_list has a "path" field and a "list" field
                let path_node = node.child_by_field_name("path");
                let list_node = node.child_by_field_name("list");

                let new_prefix = if let Some(path) = path_node {
                    let path_text = self.node_text(path, source);
                    if prefix.is_empty() {
                        path_text.to_string()
                    } else {
                        format!("{}::{}", prefix, path_text)
                    }
                } else {
                    prefix.to_string()
                };

                if let Some(list) = list_node {
                    self.extract_rust_use_tree(list, source, imports, &new_prefix);
                }
            }
            // The braces of a path, or a list without one: `use {store::open, log};`
            "use_list" => {
                let cursor = &mut node.walk();
                for child in node.named_children(cursor).filter(|c| !c.is_extra()) {
                    self.extract_rust_use_tree(child, source, imports, prefix);
                }
            }
            "use_as_clause" => {
                // e.g., `Read as IoRead`
                let path_node = node.child_by_field_name("path");
                let alias_node = node.child_by_field_name("alias");
                if let Some(path) = path_node {
                    let path_text = self.node_text(path, source).to_string();
                    let full_path = if prefix.is_empty() {
                        path_text.clone()
                    } else {
                        format!("{}::{}", prefix, path_text)
                    };
                    let local = alias_node
                        .map(|a| self.node_text(a, source).to_string())
                        .unwrap_or_else(|| {
                            path_text
                                .split("::")
                                .last()
                                .unwrap_or(&path_text)
                                .to_string()
                        });
                    imports.push(ImportInfo {
                        local_name: local,
                        source_module: full_path,
                        original_name: Some(path_text),
                        ..Default::default()
                    });
                }
            }
            "scoped_identifier" => {
                // e.g., `std::collections::HashMap`
                let full_text = self.node_text(node, source).to_string();
                let full_path = if prefix.is_empty() {
                    full_text.clone()
                } else {
                    format!("{}::{}", prefix, full_text)
                };
                let local_name = full_text
                    .split("::")
                    .last()
                    .unwrap_or(&full_text)
                    .to_string();
                imports.push(ImportInfo {
                    local_name,
                    source_module: full_path,
                    ..Default::default()
                });
            }
            "identifier" => {
                let name = self.node_text(node, source).to_string();
                let full_path = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{}::{}", prefix, name)
                };
                imports.push(ImportInfo {
                    local_name: name,
                    source_module: full_path,
                    ..Default::default()
                });
            }
            "self" => {
                // `use std::io::{self, Read}` — the `self` imports the parent module
                let local_name = prefix.split("::").last().unwrap_or(prefix).to_string();
                imports.push(ImportInfo {
                    local_name,
                    source_module: prefix.to_string(),
                    original_name: Some("self".to_string()),
                    ..Default::default()
                });
            }
            "use_wildcard" => {
                // `use std::io::*`, `use std::{io::*}`, `use std::io::{*}`
                let path = node.named_child(0).map(|p| self.node_text(p, source));
                let segments = [Some(prefix), path, Some("*")];
                let segments: Vec<&str> = segments
                    .into_iter()
                    .flatten()
                    .filter(|segment| !segment.is_empty())
                    .collect();
                imports.push(ImportInfo {
                    local_name: "*".to_string(),
                    source_module: segments.join("::"),
                    ..Default::default()
                });
            }
            _ => {
                // For other node types (e.g., `crate`, `super`), treat as identifier
                let text = self.node_text(node, source).to_string();
                if !text.is_empty() && text != "use" && text != "::" && text != ";" {
                    let full_path = if prefix.is_empty() {
                        text.clone()
                    } else {
                        format!("{}::{}", prefix, text)
                    };
                    let local_name = text.split("::").last().unwrap_or(&text).to_string();
                    imports.push(ImportInfo {
                        local_name,
                        source_module: full_path,
                        ..Default::default()
                    });
                }
            }
        }
    }

    /// The attributes written directly above `node` (`#[...]`, comments
    /// between them skipped), in source order.
    fn rust_attributes(&self, node: Node, source: &[u8]) -> Vec<String> {
        let mut attributes: Vec<String> = siblings_before(node)
            .filter(|sibling| !matches!(sibling.kind(), "line_comment" | "block_comment"))
            .take_while(|sibling| sibling.kind() == "attribute_item")
            .map(|attribute| self.node_text(attribute, source).trim().to_string())
            .collect();
        attributes.reverse();
        attributes
    }

    /// Extract Rust metadata: visibility, attributes (decorators), return type.
    fn extract_rust_metadata(&self, node: Node, source: &[u8]) -> Option<SymbolMetadata> {
        let mut meta = SymbolMetadata::default();

        // Visibility modifier
        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            if child.kind() == "visibility_modifier" {
                let vis_text = self.node_text(child, source).trim().to_string();
                meta.visibility = Some(if vis_text.starts_with("pub(crate)") {
                    Visibility::Internal
                } else if vis_text.starts_with("pub") {
                    Visibility::Public
                } else {
                    Visibility::Private
                });
                break;
            }
        }

        // Attributes (decorators): look at preceding siblings
        meta.decorators = self.rust_attributes(node, source);
        // A test function in a product file (#146); `#[cfg(test)]` modules
        // are marked where they are extracted.
        if meta
            .decorators
            .iter()
            .any(|a| classify::is_rust_test_attribute(a))
        {
            meta.test = true;
        }

        // Return type
        if node.kind() == "function_item" || node.kind() == "function_signature_item" {
            if let Some(rt) = node.child_by_field_name("return_type") {
                let text = self.node_text(rt, source).trim().to_string();
                if !text.is_empty() {
                    meta.return_type = Some(text);
                }
            }
        }

        // Type parameters
        if let Some(tp) = node.child_by_field_name("type_parameters") {
            let text = self.node_text(tp, source).trim().to_string();
            if !text.is_empty() {
                meta.type_params.push(text);
            }
        }

        if meta.visibility.is_none()
            && meta.decorators.is_empty()
            && meta.return_type.is_none()
            && meta.type_params.is_empty()
        {
            None
        } else {
            Some(meta)
        }
    }
}

/// The macros of the standard library that take expressions: a call in their
/// arguments is what it looks like.
const EXPRESSION_MACROS: [&str; 24] = [
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "matches",
    "panic",
    "print",
    "println",
    "ready",
    "todo",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
    "join",
];

/// The functions of the standard library that make a pointer to their argument.
const POINTERS_TO: [&str; 7] = [
    "Arc::clone",
    "Arc::new",
    "Box::new",
    "Box::pin",
    "Pin::new",
    "Rc::clone",
    "Rc::new",
];

/// Whether `call` is `self.name()` in the method `name`.
fn is_call_of_itself(call: &CallReference, name: &str) -> bool {
    let chain = call.chain.as_deref().unwrap_or_default();
    call.callee_name == name
        && matches!(
            chain,
            [
                ExpressionStep::This,
                ExpressionStep::Field(_),
                ExpressionStep::Call
            ]
        )
}

/// Where the bindings and imports of a Rust file are read, by its lines.
#[derive(Clone, Copy)]
pub(super) enum RustScope {
    /// The file, or an inline module in it.
    Module((u32, u32)),
    Function((u32, u32)),
}

/// The first and the last line of `node`.
fn lines(node: Node) -> (u32, u32) {
    let line = |row: usize| row as u32 + 1;
    (
        line(node.start_position().row),
        line(node.end_position().row),
    )
}

/// The segments of a path as chain steps: what stands before the last `::`,
/// and the name after it.
fn path_steps(mut segments: Vec<String>) -> Vec<ExpressionStep> {
    let Some(last) = segments.pop() else {
        return Vec::new();
    };
    match segments.is_empty() {
        true => vec![ExpressionStep::Ident(last)],
        false => vec![ExpressionStep::Path(segments), ExpressionStep::Field(last)],
    }
}

/// The name a simple pattern binds: `x`, `mut x`, `ref x`; `None` for a
/// destructuring pattern.
fn rust_pattern_name(pattern: Node, source: &[u8]) -> Option<String> {
    let text = |n: Node| n.utf8_text(source).unwrap_or_default().to_string();
    match pattern.kind() {
        "identifier" => Some(text(pattern)),
        "mut_pattern" | "ref_pattern" => {
            let cursor = &mut pattern.walk();
            let inner = pattern
                .named_children(cursor)
                .find(|c| c.kind() == "identifier");
            inner.map(text)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::{ExpressionStep, SourceLanguage, SourceParser};
    use myceliums_storage::{SymbolKind, Visibility};

    // --- Rust tests ---

    /// `#[cfg(test)]` modules and everything in them, and functions with a
    /// test attribute, are test code (#146); the rest of the file is not.
    #[test]
    fn rust_test_code_is_marked() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
pub fn product() {}

#[tokio::test]
async fn async_check() {}

#[cfg(not(test))]
mod real {
    pub fn shipped() {}
}

pub struct Server;

#[cfg(test)]
fn test_only_helper() {}

#[cfg(test)]
impl Server {
    fn for_tests() -> Self { Server }
}

impl Server {
    pub fn start(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helper() -> u32 { 1 }

    struct Fixture;

    impl Fixture {
        fn build() -> Self { Fixture }
    }

    #[test]
    fn checks() { assert_eq!(helper(), 1); }
}
"#,
            )
            .unwrap();
        let is_test = |name: &str| {
            let symbol = result
                .symbols
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("no symbol {name}"));
            symbol.metadata.as_ref().is_some_and(|m| m.test)
        };
        for name in [
            "async_check",
            "tests",
            "helper",
            "Fixture",
            "build",
            "checks",
            "test_only_helper",
            "for_tests",
        ] {
            assert!(is_test(name), "{name} should be test code");
        }
        for name in ["product", "real", "shipped", "Server", "start"] {
            assert!(!is_test(name), "{name} should be product code");
        }
    }

    #[test]
    fn test_parse_rust_function() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse("fn process(input: &str) -> Result<String> { Ok(input.to_string()) }")
            .unwrap();
        assert_eq!(result.symbols.len(), 1);
        assert_eq!(result.symbols[0].name, "process");
        assert_eq!(result.symbols[0].kind, SymbolKind::Function);
    }

    #[test]
    fn test_parse_rust_struct() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse("struct Server { port: u16, host: String }")
            .unwrap();
        assert_eq!(result.symbols.len(), 1);
        assert_eq!(result.symbols[0].name, "Server");
        assert_eq!(result.symbols[0].kind, SymbolKind::Class);
    }

    #[test]
    fn test_parse_rust_enum() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse("enum Status { Active, Inactive, Error(String) }")
            .unwrap();
        assert_eq!(result.symbols.len(), 1);
        assert_eq!(result.symbols[0].name, "Status");
        assert_eq!(result.symbols[0].kind, SymbolKind::Enum);
    }

    #[test]
    fn test_parse_rust_trait() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
trait Handler {
    fn handle(&self, req: Request) -> Response;
}
"#,
            )
            .unwrap();
        let names: Vec<&str> = result.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"Handler"));
        assert!(names.contains(&"handle"));
        assert_eq!(
            result
                .symbols
                .iter()
                .find(|s| s.name == "Handler")
                .unwrap()
                .kind,
            SymbolKind::Interface
        );
        assert_eq!(
            result
                .symbols
                .iter()
                .find(|s| s.name == "handle")
                .unwrap()
                .kind,
            SymbolKind::Method
        );
    }

    #[test]
    fn test_parse_rust_impl_block() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
struct Server { port: u16 }

impl Server {
    fn new(port: u16) -> Self { Server { port } }
    fn start(&self) -> bool { true }
}
"#,
            )
            .unwrap();
        let names: Vec<&str> = result.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"Server"));
        assert!(names.contains(&"new"));
        assert!(names.contains(&"start"));
        // Methods inside impl should have parent_name set
        let new_sym = result.symbols.iter().find(|s| s.name == "new").unwrap();
        assert_eq!(new_sym.kind, SymbolKind::Method);
        assert_eq!(new_sym.parent_name.as_deref(), Some("Server"));
    }

    #[test]
    fn test_parse_rust_trait_impl() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
impl Handler for Server {
    fn handle(&self) -> bool { true }
}
"#,
            )
            .unwrap();
        let handle = result.symbols.iter().find(|s| s.name == "handle").unwrap();
        assert_eq!(handle.kind, SymbolKind::Method);
        assert_eq!(handle.parent_name.as_deref(), Some("Server"));
    }

    #[test]
    fn test_parse_rust_const_static() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
const MAX_SIZE: usize = 1024;
static COUNTER: u32 = 0;
"#,
            )
            .unwrap();
        let max_sym = result
            .symbols
            .iter()
            .find(|s| s.name == "MAX_SIZE")
            .unwrap();
        assert_eq!(max_sym.kind, SymbolKind::Constant);
        let counter_sym = result.symbols.iter().find(|s| s.name == "COUNTER").unwrap();
        assert_eq!(counter_sym.kind, SymbolKind::Variable);
    }

    #[test]
    fn test_parse_rust_type_alias() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse("type Result<T> = std::result::Result<T, Error>;")
            .unwrap();
        assert_eq!(result.symbols.len(), 1);
        assert_eq!(result.symbols[0].name, "Result");
        assert_eq!(result.symbols[0].kind, SymbolKind::TypeAlias);
    }

    #[test]
    fn test_parse_rust_macro_definition() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
macro_rules! my_macro {
    ($x:expr) => { println!("{}", $x) };
}
"#,
            )
            .unwrap();
        assert_eq!(result.symbols.len(), 1);
        assert_eq!(result.symbols[0].name, "my_macro");
        assert_eq!(result.symbols[0].kind, SymbolKind::Function);
    }

    #[test]
    fn test_parse_rust_module() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser.parse("mod utils { fn helper() {} }").unwrap();
        let names: Vec<&str> = result.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"utils"));
        assert_eq!(
            result
                .symbols
                .iter()
                .find(|s| s.name == "utils")
                .unwrap()
                .kind,
            SymbolKind::Module
        );
    }

    #[test]
    fn test_call_extraction_rust() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
fn main() {
    let result = process(&input);
    println!("done");
    let v = Vec::new();
}
"#,
            )
            .unwrap();
        assert!(result.calls.iter().any(|c| c.callee_name == "process"));
        assert!(result.calls.iter().any(|c| c.callee_name == "println"));
        assert!(result.calls.iter().any(|c| c.callee_name == "new"));
    }

    #[test]
    fn test_import_extraction_rust() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
use std::collections::HashMap;
use std::{io, fs};
use crate::parser::SourceLanguage;
"#,
            )
            .unwrap();
        assert!(result.imports.iter().any(|i| i.local_name == "HashMap"));
        assert!(result.imports.iter().any(|i| i.local_name == "io"));
        assert!(result.imports.iter().any(|i| i.local_name == "fs"));
        assert!(result
            .imports
            .iter()
            .any(|i| i.local_name == "SourceLanguage"));
    }

    #[test]
    fn test_import_extraction_rust_mod_declaration() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser.parse("mod parser;").unwrap();
        assert_eq!(result.imports.len(), 1);
        assert_eq!(result.imports[0].local_name, "parser");
    }

    #[test]
    fn test_rust_method_call_chain() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser.parse("fn foo() { obj.method(); }").unwrap();
        let call = result.calls.iter().find(|c| c.callee_name == "method");
        assert!(call.is_some(), "should detect obj.method() call");
        let chain = call
            .unwrap()
            .chain
            .as_ref()
            .expect("method call should have a chain");
        assert_eq!(chain[0], ExpressionStep::Ident("obj".to_string()));
        assert_eq!(chain[1], ExpressionStep::Field("method".to_string()));
        assert_eq!(chain[2], ExpressionStep::Call);
    }

    #[test]
    fn test_rust_pub_function_has_visibility() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse("pub fn serve(port: u16) -> Result<()> { Ok(()) }")
            .unwrap();
        let func = result
            .symbols
            .iter()
            .find(|s| s.name == "serve")
            .expect("should find serve");
        let meta = func.metadata.as_ref().expect("should have metadata");
        assert_eq!(meta.visibility, Some(Visibility::Public));
    }

    #[test]
    fn test_rust_function_return_type() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse("fn compute(x: i32) -> Vec<String> { vec![] }")
            .unwrap();
        let func = result
            .symbols
            .iter()
            .find(|s| s.name == "compute")
            .expect("should find compute");
        let meta = func.metadata.as_ref().expect("should have metadata");
        assert!(meta.return_type.is_some(), "should have return type");
    }
}

/// What the resolver needs from Rust (#139).
#[cfg(test)]
mod resolution_facts {
    use crate::parser::{BindingValue, CallForm, ExpressionStep, SourceLanguage, SourceParser};

    const SOURCE: &str = r#"
pub struct UserService {
    validator: Validator,
}

impl Config {
    pub fn load(text: &str, repo: &mut Repo<User>) -> Self {
        let mut users = UserService::new(Repo::<User>::new());
        let handler = |q: &str| q.len();
        println!("{}", run(self.render(&text)));
        Self::new(parse(text))
    }
}
"#;

    fn parse() -> crate::parser::ParseResult {
        SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse(SOURCE)
            .unwrap()
    }

    #[test]
    fn paths_and_macro_arguments_are_calls() {
        let result = parse();
        let chain_of = |callee: &str, first: &str| {
            result
                .calls
                .iter()
                .find(|c| {
                    c.callee_name == callee
                        && c.chain.as_deref().and_then(|ch| ch.first())
                            == Some(&ExpressionStep::Path(vec![first.to_string()]))
                })
                .map(|c| c.form)
        };
        assert_eq!(chain_of("new", "UserService"), Some(CallForm::Member));
        assert_eq!(
            chain_of("new", "Repo"),
            Some(CallForm::Member),
            "turbofish dropped"
        );
        assert_eq!(chain_of("new", "Self"), Some(CallForm::Member));
        let run = result
            .calls
            .iter()
            .find(|c| c.callee_name == "run")
            .unwrap();
        assert_eq!(run.form, CallForm::Bare, "a call inside println!");
        let render = result
            .calls
            .iter()
            .find(|c| c.callee_name == "render")
            .unwrap();
        assert_eq!(render.chain.as_deref().unwrap()[0], ExpressionStep::This);
    }

    /// What `delegate!(self.poll(cx))` in `poll` does, only the macro knows.
    #[test]
    fn a_macro_that_gets_its_own_method_is_no_recursion() {
        let result = SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse(
                "impl Either {
                     fn poll(&self) { delegate!(self.poll(cx)); }
                     fn size(&self) { delegate!(self.count(), size()); }
                     fn depth(&self) { println!(\"{}\", self.depth()); }
                 }",
            )
            .unwrap();
        let calls = result
            .calls
            .iter()
            .filter(|call| call.form != CallForm::Macro);
        let calls: Vec<_> = calls
            .map(|call| format!("{} → {}", call.caller_name, call.callee_name))
            .collect();
        assert_eq!(calls, ["size → count", "size → size", "depth → depth"]);
    }

    /// A receiver or a path counts when plain names spell it out.
    #[test]
    fn a_call_in_a_macro_has_the_receiver_its_names_spell_out() {
        let result = SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse(
                "fn main() {
                     println!(\"{} {}\", store.count(), self.index.size());
                     assert_eq!(config::parse(&text), crate::config::empty());
                     assert!(rows[0].name() && open()?.is_new() && ::log::on());
                 }",
            )
            .unwrap();
        let mut calls: Vec<String> = result
            .calls
            .iter()
            .filter_map(|call| {
                let names = call.chain.as_deref()?.iter().map(|step| match step {
                    ExpressionStep::Ident(name) => name.clone(),
                    ExpressionStep::Field(name) => format!(".{name}"),
                    ExpressionStep::Path(names) => format!("{}::", names.join("::")),
                    ExpressionStep::This => "This".to_string(),
                    ExpressionStep::Call => "()".to_string(),
                    other => panic!("{other:?}"),
                });
                Some(names.collect::<Vec<_>>().join(" "))
            })
            .collect();
        calls.sort();
        assert_eq!(
            calls,
            [
                "This .index .size ()",
                "config:: .parse ()",
                "crate::config:: .empty ()",
                "store .count ()",
            ]
        );
        let names: Vec<&str> = result
            .calls
            .iter()
            .map(|call| call.callee_name.as_str())
            .collect();
        assert!(names.contains(&"open"), "a bare call: {names:?}");
        for unknown in ["name", "is_new", "on"] {
            assert!(!names.contains(&unknown), "{unknown}: {names:?}");
        }
    }

    #[test]
    fn a_wildcard_import_keeps_its_path() {
        let result = SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse("use super::*;\nuse store::{index::*, open};\nuse config::{*};\nuse log::*;\n")
            .unwrap();
        let sources: Vec<&str> = result
            .imports
            .iter()
            .filter(|import| import.local_name == "*")
            .map(|import| import.source_module.as_str())
            .collect();
        assert_eq!(
            sources,
            ["super::*", "store::index::*", "config::*", "log::*"]
        );
    }

    #[test]
    fn a_list_of_imports_needs_no_path_before_it() {
        let result = SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse("use {store::{index::Index, /* the only way in */ open}, log};\n")
            .unwrap();
        let sources: Vec<&str> = result
            .imports
            .iter()
            .map(|import| import.source_module.as_str())
            .collect();
        assert_eq!(sources, ["store::index::Index", "store::open", "log"]);
    }

    /// `Some(x) if is_open(x)` binds `x`, not `is_open`.
    #[test]
    fn the_guard_of_a_match_arm_binds_no_name() {
        let result = SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse("fn main() { match next() { Some(x) if store::is_open(x) => x, _ => 0 }; }")
            .unwrap();
        let bound: Vec<&str> = result.bindings.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(bound, ["x"]);
    }

    #[test]
    fn parameters_lets_and_struct_fields_are_bound() {
        let result = parse();
        let find = |name: &str, owner: Option<&str>| {
            result
                .bindings
                .iter()
                .find(|b| b.name == name && b.owner.as_deref() == owner)
                .unwrap_or_else(|| panic!("{name} not bound: {:?}", result.bindings))
                .value
                .clone()
        };
        assert_eq!(
            find("validator", Some("UserService")),
            BindingValue::Type("Validator".into())
        );
        assert_eq!(
            find("repo", None),
            BindingValue::Type("&mut Repo<User>".into())
        );
        assert_eq!(
            find("users", None),
            BindingValue::Expr(vec![
                ExpressionStep::Path(vec!["UserService".into()]),
                ExpressionStep::Field("new".into()),
                ExpressionStep::Call
            ])
        );
        assert_eq!(find("handler", None), BindingValue::Unknown);
        assert_eq!(find("q", None), BindingValue::Type("&str".into()));
    }

    #[test]
    fn statics_and_consts_are_typed_bindings() {
        let result = SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse("static REGISTRY: Registry = Registry::new();\nconst LIMIT: usize = 3;\n")
            .unwrap();
        let registry = result
            .bindings
            .iter()
            .find(|b| b.name == "REGISTRY")
            .unwrap();
        assert_eq!(registry.value, BindingValue::Type("Registry".into()));
        assert_eq!(registry.scope, crate::parser::FILE_SCOPE);
        assert!(result.bindings.iter().any(|b| b.name == "LIMIT"));
    }

    #[test]
    fn a_trait_impl_records_the_trait_as_a_base_of_the_type() {
        let result = SourceParser::new(SourceLanguage::Rust)
            .unwrap()
            .parse("impl Greeter for Bot {}\nimpl<T> fmt::Display for Wrapper<T> {}\nimpl Bot {}\n")
            .unwrap();
        let declared: Vec<(&str, u32, &[String], bool)> = result
            .declared
            .iter()
            .map(|d| (d.name.as_str(), d.line, d.bases.as_slice(), d.elsewhere))
            .collect();
        assert_eq!(
            declared,
            [
                ("Bot", 1, &["Greeter".to_string()][..], true),
                ("Wrapper", 2, &["fmt::Display".to_string()][..], true),
            ]
        );
    }
}
