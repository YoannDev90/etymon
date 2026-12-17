//! Rust, read with tree-sitter.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::Error;
use crate::extractor::SemanticExtractor;
use crate::symbol::{Call, Extract, Import, Kind, Link, Symbol};
use crate::tokens;

/// The Rust extractor.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rust;

impl SemanticExtractor for Rust {
    fn language(&self) -> &'static str {
        "rust"
    }

    fn supports(&self, path: &Path) -> bool {
        path.extension().is_some_and(|extension| extension == "rs")
    }

    fn version(&self) -> u32 {
        4
    }

    fn extract(&self, source: &[u8]) -> Result<Extract, Error> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .map_err(|error| Error::Parse(error.to_string()))?;

        let tree = parser
            .parse(source, None)
            .ok_or_else(|| Error::Parse("no tree".to_string()))?;

        let mut symbols = Vec::new();
        let mut functions = Vec::new();
        walk(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut symbols,
            &mut functions,
            false,
        );
        symbols.sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));

        let table: HashSet<&str> = symbols.iter().map(|symbol| symbol.name.as_str()).collect();
        let mut links = Vec::new();
        let mut calls = Vec::new();
        for (node, name) in &functions {
            let scope = name.rsplit_once("::").map_or("", |(parent, _)| parent);
            let impl_type = scope.split("::").next().filter(|name| !name.is_empty());
            let resolver = Resolver {
                scope,
                impl_type,
                table: &table,
                types: local_types(*node, source, scope, &table),
            };
            collect_calls(*node, source, name, &resolver, &mut links, &mut calls);
        }

        let mut imports = Vec::new();
        collect_imports(tree.root_node(), source, &mut imports);

        Ok(Extract {
            language: self.language().to_string(),
            symbols,
            links,
            imports,
            calls,
        })
    }
}

fn walk<'tree>(
    node: Node<'tree>,
    source: &[u8],
    scope: &mut Vec<String>,
    out: &mut Vec<Symbol>,
    functions: &mut Vec<(Node<'tree>, String)>,
    in_impl: bool,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "function_item" => {
                let kind = if in_impl {
                    Kind::Method
                } else {
                    Kind::Function
                };
                let name = push(out, kind, scope, &child, source);
                functions.push((child, name));
            }
            "struct_item" => {
                push(out, Kind::Struct, scope, &child, source);
            }
            "enum_item" => {
                push(out, Kind::Enum, scope, &child, source);
            }
            "union_item" => {
                push(out, Kind::Union, scope, &child, source);
            }
            "trait_item" => {
                push(out, Kind::Trait, scope, &child, source);
                let name = name_of(&child, source);
                scope.push(name);
                walk(child, source, scope, out, functions, false);
                scope.pop();
            }
            "type_item" => {
                push(out, Kind::Type, scope, &child, source);
            }
            "const_item" => {
                push(out, Kind::Constant, scope, &child, source);
            }
            "static_item" => {
                push(out, Kind::Static, scope, &child, source);
            }
            "macro_definition" => {
                push(out, Kind::Macro, scope, &child, source);
            }
            "mod_item" => {
                push(out, Kind::Module, scope, &child, source);
                if child.child_by_field_name("body").is_some() {
                    let name = name_of(&child, source);
                    scope.push(name);
                    walk(child, source, scope, out, functions, false);
                    scope.pop();
                }
            }
            "impl_item" => {
                let name = impl_name(&child, source);
                push_named(out, Kind::Impl, scope, &name, &child, source, None);
                scope.push(name);
                walk(child, source, scope, out, functions, true);
                scope.pop();
            }
            _ => walk(child, source, scope, out, functions, in_impl),
        }
    }
}

fn push(
    out: &mut Vec<Symbol>,
    kind: Kind,
    scope: &[String],
    node: &Node<'_>,
    source: &[u8],
) -> String {
    let name = name_of(node, source);
    push_named(
        out,
        kind,
        scope,
        &name,
        node,
        source,
        node.child_by_field_name("name"),
    )
}

fn push_named(
    out: &mut Vec<Symbol>,
    kind: Kind,
    scope: &[String],
    name: &str,
    node: &Node<'_>,
    source: &[u8],
    skip: Option<Node<'_>>,
) -> String {
    let mut qualified = scope.to_vec();
    qualified.push(name.to_string());
    let qualified = qualified.join("::");

    let (fingerprint, sketch) = tokens::fingerprint(*node, source, skip);

    out.push(Symbol::new(
        kind,
        qualified.clone(),
        node.start_position().row + 1,
        node.end_position().row + 1,
        fingerprint,
        sketch,
        tokens::signature(*node, source, skip),
    ));

    qualified
}

fn name_of(node: &Node<'_>, source: &[u8]) -> String {
    node.child_by_field_name("name")
        .and_then(|name| name.utf8_text(source).ok())
        .unwrap_or("<anonymous>")
        .to_string()
}

fn impl_name(node: &Node<'_>, source: &[u8]) -> String {
    let target = node
        .child_by_field_name("type")
        .and_then(|name| name.utf8_text(source).ok())
        .unwrap_or("<anonymous>");

    match node
        .child_by_field_name("trait")
        .and_then(|name| name.utf8_text(source).ok())
    {
        Some(trait_name) => format!("{trait_name} for {target}"),
        None => target.to_string(),
    }
}

/// What one function knows about names while its calls are read.
struct Resolver<'a, 's> {
    scope: &'a str,
    impl_type: Option<&'a str>,
    table: &'a HashSet<&'s str>,
    types: HashMap<String, String>,
}

/// Collects the calls inside one function.
///
/// A normal call expression is read directly. A macro token tree is scanned as
/// tokens because tree-sitter deliberately does not parse expressions inside
/// `println!`, `format!` or `vec!`; a call written there is still a call.
fn collect_calls(
    node: Node<'_>,
    source: &[u8],
    caller: &str,
    resolver: &Resolver<'_, '_>,
    links: &mut Vec<Link>,
    calls: &mut Vec<Call>,
) {
    if node.kind() == "macro_invocation" {
        let mut cursor = node.walk();
        if let Some(tree) = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "token_tree")
        {
            collect_macro_calls(tree, source, caller, resolver, links, calls);
        }
    }

    if node.kind() == "call_expression"
        && let Some(function) = node.child_by_field_name("function")
        && let Some(callee) = callee_name(function, source)
    {
        let line = node.start_position().row + 1;
        match resolve(&callee, resolver) {
            Some(to) => push_link(
                links,
                Link {
                    from: caller.to_string(),
                    to,
                    line,
                },
            ),
            None => {
                // A bare name may come from an import, and a path that starts at
                // the crate root names its module outright; both are for the
                // repository pass, which knows the other files. A receiver this
                // file cannot type, or a path into another crate, stays dropped.
                let resolvable_later = !callee.contains('.')
                    && (!callee.contains("::")
                        || callee.starts_with("crate::")
                        || callee.starts_with("self::")
                        || callee.starts_with("super::"));
                if resolvable_later {
                    push_call(
                        calls,
                        Call {
                            from: caller.to_string(),
                            name: callee,
                            line,
                        },
                    );
                }
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_calls(child, source, caller, resolver, links, calls);
    }
}

#[derive(Debug)]
struct Token {
    kind: String,
    text: String,
    line: usize,
}

fn collect_macro_calls(
    tree: Node<'_>,
    source: &[u8],
    caller: &str,
    resolver: &Resolver<'_, '_>,
    links: &mut Vec<Link>,
    calls: &mut Vec<Call>,
) {
    let mut tokens = Vec::new();
    flatten_tokens(tree, source, &mut tokens);

    let mut index = 0;
    while index < tokens.len() {
        if !is_name_token(&tokens[index]) {
            index += 1;
            continue;
        }

        let mut path = tokens[index].text.clone();
        let mut end = index + 1;
        while end + 1 < tokens.len() && tokens[end].text == "." && is_name_token(&tokens[end + 1]) {
            path.push('.');
            path.push_str(&tokens[end + 1].text);
            end += 2;
        }

        let mut start = index;
        while start >= 2 && tokens[start - 1].text == "::" && is_name_token(&tokens[start - 2]) {
            path = format!("{}::{path}", tokens[start - 2].text);
            start -= 2;
        }

        if tokens.get(end).is_some_and(|token| token.text == "(") {
            let line = tokens[index].line;
            match resolve(&path, resolver) {
                Some(to) => push_link(
                    links,
                    Link {
                        from: caller.to_string(),
                        to,
                        line,
                    },
                ),
                None => {
                    if !path.contains("::") && !path.contains('.') {
                        push_call(
                            calls,
                            Call {
                                from: caller.to_string(),
                                name: path,
                                line,
                            },
                        );
                    }
                }
            }
        }
        index = end;
    }
}

fn flatten_tokens(node: Node<'_>, source: &[u8], out: &mut Vec<Token>) {
    if node.child_count() == 0 {
        if let Ok(text) = node.utf8_text(source)
            && !text.is_empty()
        {
            out.push(Token {
                kind: node.kind().to_string(),
                text: text.to_string(),
                line: node.start_position().row + 1,
            });
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        flatten_tokens(child, source, out);
    }
}

fn is_name_token(token: &Token) -> bool {
    matches!(
        token.kind.as_str(),
        "identifier" | "field_identifier" | "type_identifier"
    )
}

fn push_link(links: &mut Vec<Link>, link: Link) {
    if !links.iter().any(|existing| {
        existing.from == link.from && existing.to == link.to && existing.line == link.line
    }) {
        links.push(link);
    }
}

fn push_call(calls: &mut Vec<Call>, call: Call) {
    if !calls.iter().any(|existing| {
        existing.from == call.from && existing.name == call.name && existing.line == call.line
    }) {
        calls.push(call);
    }
}

/// The variables whose type this function states or makes obvious.
///
/// A name that is bound to two different types is dropped rather than guessed:
/// the point of the pass is a correct edge, not a larger graph.
fn local_types(
    function: Node<'_>,
    source: &[u8],
    scope: &str,
    table: &HashSet<&str>,
) -> HashMap<String, String> {
    let impl_type = scope.rsplit_once("::").map_or(scope, |(parent, _)| parent);
    let mut types = HashMap::new();
    let mut ambiguous = HashSet::new();

    if let Some(parameters) = function.child_by_field_name("parameters") {
        let mut cursor = parameters.walk();
        for parameter in parameters.named_children(&mut cursor) {
            if parameter.kind() != "parameter" {
                continue;
            }
            let Some(pattern) = parameter.child_by_field_name("pattern") else {
                continue;
            };
            let Some(name) = pattern_name(pattern, source) else {
                continue;
            };
            if let Some(ty) = parameter
                .child_by_field_name("type")
                .and_then(|node| type_name(node, source))
            {
                record_type(&mut types, &mut ambiguous, name, ty);
            }
        }
    }

    if let Some(body) = function.child_by_field_name("body") {
        collect_lets(body, source, impl_type, table, &mut types, &mut ambiguous);
    }
    types
}

fn record_type(
    types: &mut HashMap<String, String>,
    ambiguous: &mut HashSet<String>,
    name: String,
    ty: String,
) {
    if ambiguous.contains(&name) {
        return;
    }
    if types.get(&name).is_some_and(|existing| existing != &ty) {
        types.remove(&name);
        ambiguous.insert(name);
        return;
    }
    types.insert(name, ty);
}

fn collect_lets(
    node: Node<'_>,
    source: &[u8],
    impl_type: &str,
    table: &HashSet<&str>,
    types: &mut HashMap<String, String>,
    ambiguous: &mut HashSet<String>,
) {
    if node.kind() == "function_item" {
        return;
    }
    if node.kind() == "let_declaration"
        && let Some(pattern) = node.child_by_field_name("pattern")
        && let Some(name) = pattern_name(pattern, source)
    {
        let inferred = node
            .child_by_field_name("type")
            .and_then(|node| type_name(node, source))
            .or_else(|| {
                node.child_by_field_name("value")
                    .and_then(|value| infer_value(value, source, impl_type, table))
            });
        if let Some(ty) = inferred {
            record_type(types, ambiguous, name, ty);
        }
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_lets(child, source, impl_type, table, types, ambiguous);
    }
}

fn pattern_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => node.utf8_text(source).ok().map(ToString::to_string),
        "mut_pattern" | "ref_pattern" | "reference_pattern" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .find_map(|child| pattern_name(child, source))
        }
        _ => None,
    }
}

fn type_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    let raw = node.utf8_text(source).ok()?.trim();
    let raw = raw.strip_prefix('&').unwrap_or(raw).trim();
    let raw = raw.strip_prefix("mut ").unwrap_or(raw).trim();
    let raw = if raw.starts_with('\'') {
        raw.split_once(' ').map_or(raw, |(_, rest)| rest.trim())
    } else {
        raw
    };
    let raw = raw.rsplit("::").next().unwrap_or(raw).trim();
    (!raw.is_empty()).then(|| raw.to_string())
}

fn infer_value(
    node: Node<'_>,
    source: &[u8],
    impl_type: &str,
    table: &HashSet<&str>,
) -> Option<String> {
    match node.kind() {
        "struct_expression" => node
            .child_by_field_name("type")
            .or_else(|| {
                let mut cursor = node.walk();
                node.named_children(&mut cursor)
                    .find(|child| child.kind() == "type_identifier")
            })
            .and_then(|node| type_name(node, source)),
        "call_expression" => {
            let function = node.child_by_field_name("function")?;
            let path = function.utf8_text(source).ok()?;
            if path.starts_with("Self::") {
                return Some(impl_type.to_string());
            }
            let (ty, _) = path.rsplit_once("::")?;
            let ty = ty.rsplit("::").next().unwrap_or(ty);
            (!ty.is_empty()).then(|| ty.to_string())
        }
        "identifier" => {
            let name = node.utf8_text(source).ok()?;
            let looks_like_type = name.chars().next().is_some_and(char::is_uppercase);
            (looks_like_type && table.contains(name)).then(|| name.to_string())
        }
        _ => None,
    }
}

/// Collects every `use` declaration of a file.
fn collect_imports(node: Node<'_>, source: &[u8], out: &mut Vec<Import>) {
    if node.kind() == "use_declaration" {
        if let Some(argument) = node.child_by_field_name("argument") {
            collect_use_tree(argument, source, "", out);
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_imports(child, source, out);
    }
}

fn collect_use_tree(node: Node<'_>, source: &[u8], prefix: &str, out: &mut Vec<Import>) {
    let text = |node: Node<'_>| node.utf8_text(source).unwrap_or("").to_string();

    match node.kind() {
        "identifier" | "scoped_identifier" => {
            let name = text(node);
            out.push(Import {
                local: last_segment(&name).to_string(),
                path: join(prefix, &name),
            });
        }
        "scoped_use_list" => {
            let base = node
                .child_by_field_name("path")
                .map_or_else(|| prefix.to_string(), |path| join(prefix, &text(path)));
            if let Some(list) = node.child_by_field_name("list") {
                collect_use_tree(list, source, &base, out);
            }
        }
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_use_tree(child, source, prefix, out);
            }
        }
        "use_as_clause" => {
            let path = node
                .child_by_field_name("path")
                .map_or_else(String::new, text);
            let local = node
                .child_by_field_name("alias")
                .map_or_else(|| last_segment(&path).to_string(), text);
            out.push(Import {
                local,
                path: join(prefix, &path),
            });
        }
        _ => {}
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn callee_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" | "scoped_identifier" | "field_expression" => {
            node.utf8_text(source).ok().map(ToString::to_string)
        }
        "generic_function" => node
            .child_by_field_name("function")
            .and_then(|function| callee_name(function, source)),
        _ => None,
    }
}

/// Resolves a callee written in the source against the symbols of this file.
///
/// `self.method()` is a method of the enclosing impl; `Type::method` must exist
/// verbatim; a bare `name` is looked for in the enclosing impl first, then at the
/// top level. A receiver whose type the function states or makes obvious, such
/// as `let parser = Parser::new()`, resolves through that type. Anything still
/// unknown is dropped: a wrong edge is worse than no edge.
fn resolve(callee: &str, resolver: &Resolver<'_, '_>) -> Option<String> {
    if let Some(rest) = callee.strip_prefix("Self::") {
        let ty = resolver.impl_type?;
        let qualified = format!("{ty}::{rest}");
        return resolver
            .table
            .contains(qualified.as_str())
            .then_some(qualified);
    }
    let callee = callee.strip_prefix("self.").unwrap_or(callee);

    if let Some((receiver, method)) = callee.split_once('.') {
        if method.contains('.') {
            return None;
        }
        let ty = resolver.types.get(receiver)?;
        let qualified = format!("{ty}::{method}");
        return resolver
            .table
            .contains(qualified.as_str())
            .then_some(qualified);
    }
    if callee.contains("::") {
        if resolver.table.contains(callee) {
            return Some(callee.to_string());
        }
        for prefix in ["crate::", "self::"] {
            if let Some(rest) = callee.strip_prefix(prefix)
                && resolver.table.contains(rest)
            {
                return Some(rest.to_string());
            }
        }
        let parts: Vec<&str> = callee.split("::").collect();
        for index in 1..parts.len() {
            let suffix = parts[index..].join("::");
            if resolver.table.contains(suffix.as_str()) {
                return Some(suffix);
            }
        }
        return None;
    }
    if !resolver.scope.is_empty() {
        let qualified = format!("{}::{callee}", resolver.scope);
        if resolver.table.contains(qualified.as_str()) {
            return Some(qualified);
        }
    }

    resolver.table.contains(callee).then(|| callee.to_string())
}
