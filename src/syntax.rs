//! Finds the symbols of a source file with Tree-sitter.
//!
//! The queries in `queries/` say what to list. Their captures:
//!
//! * `@symbol.<kind>`: the node of a symbol, with its kind.
//! * `@name`: its name. Without one, `named` works it out.
//! * `@declarator`: the C declarator that holds the name.
//! * `@target`: the left side of a JavaScript assignment.
//! * `@receiver`, `@trait`, `@type`: what qualifies a Go method, a Kotlin
//!   extension and a Rust impl.
//! * `@value`: the value of a JavaScript variable.
//! * `@body`: where the signature ends, if that is not the `body` field.
//! * `@outer` around `@inner`: a statement that belongs to the symbol in it.
//! * `@attribute`: belongs to the symbol below it. Left out of signatures.
//! * `@annotation`: only left out of signatures.
//! * `@comment`: belongs to the symbol below it if it documents that.
//! * `@code`: a closure and the like. Makes a property more than a field.
//! * `@accessor`: belongs to the Kotlin property before it.
//! * `@tail`: text that belongs to the symbol on the line before it.
//!
//! If several patterns match one symbol, the first one in the file counts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::ops::Range;
use std::path::Path;

use serde::{Serialize, Serializer};
use tree_sitter::{Node, Parser, Tree};

use crate::encoding::{self, TextEncoding};
use crate::language::Language;
use crate::model::{Error, ErrorCode};
use crate::query::Query;
use crate::reader::{binary, cannot_read, open};

/// Larger files are refused: a syntax tree takes many times their size.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Bytes of a scope. Deeper nesting, as in generated code, is not spelled out:
/// the names together could take far more memory than the file.
const MAX_SCOPE: usize = 1000;

macro_rules! kinds {
    ($($kind:ident $name:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Kind { $($kind,)* }

        impl Kind {
            pub fn name(self) -> &'static str {
                match self { $(Self::$kind => $name,)* }
            }

            fn from_name(name: &str) -> Option<Self> {
                match name { $($name => Some(Self::$kind),)* _ => None }
            }
        }
    };
}

kinds! {
    Actor "actor",
    Annotation "annotation",
    Class "class",
    Concept "concept",
    Const "const",
    Constructor "constructor",
    Delegate "delegate",
    Destructor "destructor",
    Enum "enum",
    Event "event",
    Extension "extension",
    Function "function",
    Impl "impl",
    Indexer "indexer",
    Interface "interface",
    Macro "macro",
    Method "method",
    Module "module",
    Namespace "namespace",
    Object "object",
    Operator "operator",
    Property "property",
    Protocol "protocol",
    Record "record",
    Static "static",
    Struct "struct",
    Trait "trait",
    Type "type",
    Union "union",
    Variable "variable",
}

impl Serialize for Kind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

impl Kind {
    /// Types whose functions are methods.
    fn has_methods(self) -> bool {
        matches!(
            self,
            Self::Actor
                | Self::Class
                | Self::Enum
                | Self::Extension
                | Self::Impl
                | Self::Interface
                | Self::Object
                | Self::Protocol
                | Self::Record
                | Self::Struct
                | Self::Trait
                | Self::Union
        )
    }

    /// Code whose variables are local.
    fn is_code(self) -> bool {
        matches!(
            self,
            Self::Constructor
                | Self::Destructor
                | Self::Event
                | Self::Function
                | Self::Indexer
                | Self::Method
                | Self::Operator
                | Self::Property
        )
    }

    fn is_value(self) -> bool {
        matches!(self, Self::Const | Self::Static | Self::Variable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub kind: Kind,
    /// Qualified with `::` in every language.
    pub name: String,
    /// First line, with attributes and documentation.
    pub start: usize,
    pub end: usize,
    /// Number of listed symbols around it.
    pub depth: usize,
    /// On one line, without attributes, comments and body.
    pub signature: String,
    /// A prototype, an overload signature and the like: if the symbol is also
    /// defined in the file, that is the one to show.
    pub is_declaration: bool,
}

/// All symbols of a file, in the order of their first lines.
#[derive(Debug)]
pub struct Outline {
    pub language: Language,
    pub encoding: TextEncoding,
    pub replacements: usize,
    pub total_lines: usize,
    /// The file has syntax errors, so symbols may be missing.
    pub is_partial: bool,
    pub symbols: Vec<Symbol>,
    /// Kept so that the caller decides whether to spend time on freeing it.
    pub(crate) tree: Tree,
}

pub fn parse(path: &Path) -> Result<Outline, Error> {
    let failed = |error| cannot_read(path, &error);
    let mut file = open(path).map_err(failed)?;
    let Some(encoding) = encoding::sniff(&mut file).map_err(failed)? else {
        return Err(binary(path));
    };
    let language = Language::supported(path)?;
    if file.metadata().map_err(failed)?.len() > MAX_BYTES {
        return Err(too_large(path));
    }
    let (text, encoding, replacements) = decode(&mut file, encoding).map_err(failed)?;
    let language = language.refine(path, &text);
    let (tree, symbols) = symbols_of(&text, language);
    let breaks = text.bytes().filter(|byte| *byte == b'\n').count();
    let open_line = !text.is_empty() && !text.ends_with('\n');
    Ok(Outline {
        language,
        encoding,
        replacements,
        total_lines: breaks + usize::from(open_line),
        is_partial: tree.root_node().has_error(),
        symbols,
        tree,
    })
}

/// The symbols of text that is not on disk, such as the old version of a file,
/// and whether it has syntax errors. `path` tells the language.
pub(crate) fn parse_text(path: &Path, text: &str) -> Result<(Vec<Symbol>, bool), Error> {
    let language = Language::supported(path)?;
    if text.len() as u64 > MAX_BYTES {
        return Err(too_large(path));
    }
    let (tree, symbols) = symbols_of(text, language.refine(path, text));
    Ok((symbols, tree.root_node().has_error()))
}

fn too_large(path: &Path) -> Error {
    Error::new(
        ErrorCode::Io,
        format!("'{}' is over 10 MB, the limit for outlines", path.display()),
    )
}

/// The whole text, decoded as `read` does, so that lines are the same.
fn decode(
    file: &mut File,
    mut encoding: TextEncoding,
) -> std::io::Result<(String, TextEncoding, usize)> {
    let mut text = String::new();
    let mut replacements = encoding::decode(file, encoding, |piece| text += piece)?;
    if replacements.is_none() {
        encoding = encoding::identify(file)?;
        text.clear();
        replacements = encoding::decode(file, encoding, |piece| text += piece)?;
    }
    Ok((text, encoding, replacements.unwrap_or_default()))
}

fn symbols_of(text: &str, language: Language) -> (Tree, Vec<Symbol>) {
    let (grammar, query) = language.definition().expect("the language is supported");
    let query = Query::new(&grammar, query);
    let mut parser = Parser::new();
    parser
        .set_language(&grammar)
        .expect("the grammar fits the library");
    let tree = parser.parse(text, None).expect("nothing cancels parsing");
    let symbols = Finder::run(text, language, &query, &tree);
    (tree, symbols)
}

/// A symbol before it is put in its place among the others.
struct Found {
    kind: Kind,
    /// Index of its pattern: of several for one symbol, the first counts.
    pattern: usize,
    /// Where the name stands, which tells symbols of one statement apart.
    key: usize,
    name: String,
    /// Scope written in the name itself, as in `void Reader::open() {}`.
    scope: String,
    node: usize,
    /// The whole statement, without what is above it.
    range: Range<usize>,
    body: Option<usize>,
    /// Counts only as a direct part of a listed variable.
    is_member: bool,
    /// A property that only stores a value. Listed if that takes several lines
    /// or has code in it.
    is_field: bool,
    /// A C# namespace without braces: what follows is in it.
    is_file_scoped: bool,
}

/// A Kotlin getter or setter that stands beside its property.
struct Accessor {
    range: Range<usize>,
    has_body: bool,
}

/// A comment or attribute.
struct Extra {
    range: Range<usize>,
    /// Makes a symbol below it start here. A plain comment only does so when
    /// something that attaches is above it.
    attaches: bool,
}

struct Finder<'a> {
    text: &'a str,
    language: Language,
    /// Where each line starts.
    lines: Vec<usize>,
    /// Comments and attributes that can stand above a symbol.
    above: Vec<Extra>,
    /// What signatures leave out.
    hidden: Vec<Range<usize>>,
    tails: Vec<Range<usize>>,
    /// Closures and the like, in the order of the file.
    code: Vec<Range<usize>>,
    accessors: Vec<Accessor>,
}

/// The captures of one match, apart from comments and attributes.
#[derive(Default)]
struct Captures<'q, 't>(Vec<(&'q str, Node<'t>)>);

impl<'t> Captures<'_, 't> {
    fn get(&self, name: &str) -> Option<Node<'t>> {
        let found = self.0.iter().find(|(other, _)| *other == name);
        found.map(|(_, node)| *node)
    }
}

impl<'a> Finder<'a> {
    fn run(text: &'a str, language: Language, query: &Query, tree: &Tree) -> Vec<Symbol> {
        let breaks = text.bytes().enumerate().filter(|(_, byte)| *byte == b'\n');
        let mut finder = Self {
            text,
            language,
            lines: std::iter::once(0)
                .chain(breaks.map(|(index, _)| index + 1))
                .collect(),
            above: Vec::new(),
            hidden: Vec::new(),
            tails: Vec::new(),
            code: Vec::new(),
            accessors: Vec::new(),
        };
        let mut found = finder.search(query, tree);
        finder.above.sort_by_key(|extra| extra.range.end);
        finder.hidden.sort_by_key(|range| range.start);
        // One entry per name; then outer symbols before inner ones.
        found.sort_by_key(|symbol| (symbol.key, symbol.pattern));
        found.dedup_by_key(|symbol| symbol.key);
        finder.complete_properties(&mut found);
        found.sort_by_key(|symbol| (symbol.range.start, usize::MAX - symbol.range.end));
        finder.nest(found)
    }

    fn search(&mut self, query: &Query, tree: &Tree) -> Vec<Found> {
        let mut found = Vec::new();
        // From a node to the statement around it.
        let mut outer: HashMap<usize, (usize, Range<usize>)> = HashMap::new();
        query.run(tree, |one| {
            let mut captures = Captures::default();
            for (name, node) in one.captures {
                match name {
                    "comment" => self.add_comment(node.byte_range()),
                    "attribute" => {
                        self.hidden.push(node.byte_range());
                        self.above.push(Extra {
                            range: node.byte_range(),
                            attaches: true,
                        });
                    }
                    "annotation" => self.hidden.push(node.byte_range()),
                    "tail" => self.tails.push(node.byte_range()),
                    "code" => self.code.push(node.byte_range()),
                    name => captures.0.push((name, node)),
                }
            }
            if let (Some(around), Some(inner)) = (captures.get("outer"), captures.get("inner")) {
                outer.insert(inner.id(), (around.id(), around.byte_range()));
            }
            if let Some(accessor) = captures.get("accessor") {
                self.accessors.push(Accessor {
                    range: accessor.byte_range(),
                    has_body: captures.get("body").is_some(),
                });
            }
            found.extend(self.resolve(one.pattern, &captures));
        });
        for symbol in &mut found {
            let mut node = symbol.node;
            while let Some((id, range)) = outer.get(&node) {
                // In parentheses, each part of a Go declaration is its own.
                if self.language == Language::Go
                    && self.text[range.start..symbol.range.start].contains('(')
                {
                    break;
                }
                node = *id;
                symbol.range = range.clone();
            }
        }
        found
    }

    /// Joins Kotlin properties with their accessors, and leaves out fields.
    fn complete_properties(&self, found: &mut Vec<Found>) {
        let is_property = |symbol: &Found| symbol.kind == Kind::Property || symbol.kind.is_value();
        if !self.accessors.is_empty() {
            let mut ends: BTreeMap<usize, usize> = found
                .iter()
                .enumerate()
                .filter(|(_, symbol)| is_property(symbol))
                .map(|(index, symbol)| (symbol.range.end, index))
                .collect();
            for accessor in &self.accessors {
                // The last one to end before it, as nothing stands between them.
                let Some((&end, &index)) = ends.range(..=accessor.range.start).next_back() else {
                    continue;
                };
                ends.remove(&end);
                ends.insert(accessor.range.end, index);
                let symbol = &mut found[index];
                symbol.range.end = accessor.range.end;
                symbol.body.get_or_insert(accessor.range.start);
                if accessor.has_body {
                    symbol.kind = Kind::Property;
                    symbol.is_field = false;
                }
            }
        }
        found.retain_mut(|symbol| {
            if !symbol.is_field {
                return true;
            }
            let end = symbol.body.unwrap_or(symbol.range.end);
            let line = self.text[symbol.key..end].trim_end().find('\n');
            let line = line.map(|length| symbol.key + length);
            let first = self
                .code
                .partition_point(|code| code.start < symbol.range.start);
            let code = self.code.get(first).map(|code| code.start);
            let code = code.filter(|start| *start < symbol.range.end);
            // The signature ends at the first of them.
            let body = line.into_iter().chain(code).min();
            symbol.body = symbol.body.into_iter().chain(body).min();
            body.is_some()
        });
    }

    fn add_comment(&mut self, range: Range<usize>) {
        self.hidden.push(range.clone());
        // Behind code, it belongs to that code.
        if !self.before_on_line(range.start).trim_start().is_empty() {
            return;
        }
        let text = &self.text[range.clone()];
        let is_doc = (text.starts_with("///") && !text.starts_with("////"))
            || (text.starts_with("/**") && !text.starts_with("/***") && text != "/**/");
        // Such comments are for the interpreter, at the top of the file.
        let is_setting = text.starts_with('#')
            && self.line_of(range.start) <= 3
            && ["#!", "coding:", "coding=", "frozen_string_literal:"]
                .iter()
                .any(|setting| text.contains(setting));
        let attaches = is_doc || (self.language.plain_comments_document() && !is_setting);
        self.above.push(Extra { range, attaches });
    }

    fn resolve(&self, pattern: usize, captures: &Captures) -> Option<Found> {
        let mut symbols = captures.0.iter();
        let (mut kind, node) =
            symbols.find_map(|(name, node)| Some((name.strip_prefix("symbol.")?, *node)))?;
        let is_member = kind == "member";
        let is_fixed_field = kind == "fixed_field";
        let is_field = kind == "field";
        if is_member {
            kind = "method";
        } else if is_fixed_field {
            kind = "const";
        } else if is_field {
            kind = "property";
        }
        let mut kind = Kind::from_name(kind).expect("the query names a known kind");
        let name_node = captures.get("name");
        if is_fixed_field && !self.is_constant_field(node.start_byte(), name_node?.start_byte()) {
            return None;
        }
        // An import in all but name.
        if captures
            .get("value")
            .is_some_and(|value| self.of(value).starts_with("require("))
        {
            return None;
        }
        let mut key = name_node.map_or(node.start_byte(), |name| name.start_byte());
        let mut scope = String::new();
        let is_c = matches!(self.language, Language::C | Language::Cpp);
        let name = if let Some(declarator) = captures.get("declarator") {
            let declared = self.declared(declarator)?;
            key = declared.key;
            scope = declared.scope;
            let is_code = declared.is_function;
            match kind {
                Kind::Variable if is_code => kind = Kind::Function,
                // A field, unless it is a constant.
                Kind::Method if !is_code => {
                    if !self.is_constant_field(node.start_byte(), key) {
                        return None;
                    }
                    kind = Kind::Const;
                }
                Kind::Function if !is_code => return None,
                _ => {}
            }
            declared.name
        } else if let Some(target) = captures.get("target") {
            let path = self.assigned_path(target)?;
            let (last, before) = path.split_last()?;
            if kind == Kind::Function && !before.is_empty() {
                kind = Kind::Method;
            }
            // Of plain objects, only the exports of a module are listed.
            if kind == Kind::Variable && *last != "exports" {
                return None;
            }
            scope = before.join("::");
            (*last).to_owned()
        } else if kind == Kind::Impl {
            let on = self.type_name(captures.get("type")?);
            key = node.start_byte();
            match captures.get("trait") {
                Some(name) => format!("{} for {on}", collapse(self.of(name))),
                None => on,
            }
        } else if let Some(name) = name_node {
            if kind == Kind::Extension && name.kind() == "user_type" {
                self.type_path(name)?
            } else if is_c {
                let declared = self.declared(name)?;
                scope = declared.scope;
                declared.name
            } else {
                self.plain_name(kind, self.of(name))
            }
        } else {
            match kind {
                Kind::Indexer if self.language == Language::Swift => "subscript".to_owned(),
                Kind::Indexer => "this".to_owned(),
                Kind::Constructor if self.language == Language::Swift => "init".to_owned(),
                Kind::Constructor => "constructor".to_owned(),
                Kind::Destructor => "deinit".to_owned(),
                Kind::Object => "Companion".to_owned(),
                Kind::Operator => self.operator_name(node)?,
                _ => "default".to_owned(),
            }
        };
        if let Some(receiver) = captures.get("receiver")
            && self.language == Language::Kotlin
        {
            scope = self.type_path(receiver).unwrap_or_default();
        } else if let Some(receiver) = captures.get("receiver") {
            // `(r *Reader[T])`: the last word before the type arguments.
            let text = self.of(receiver).trim_matches(['(', ')', ' ']);
            let text = text.split('[').next().unwrap_or_default();
            let last = text.split_whitespace().last().unwrap_or_default();
            scope = last.trim_start_matches('*').to_owned();
        }
        let is_blank = name == "_" && (kind.is_value() || self.language == Language::Go);
        if name.is_empty() || is_blank {
            return None;
        }
        // The arrow function of a listed constant gives its body explicitly;
        // the fields of a tuple struct are worth showing.
        let body = captures.get("body").or_else(|| {
            let body = node.child_by_field_name("body");
            body.filter(|body| !self.of(*body).starts_with('('))
        });
        let mut body = body.map(|body| body.start_byte());
        if is_c && body.is_some() {
            let mut cursor = node.walk();
            let mut children = node.children(&mut cursor);
            let list = children.find(|child| child.kind() == "field_initializer_list");
            body = list.map(|list| list.start_byte()).or(body);
        }
        Some(Found {
            kind,
            pattern,
            key,
            name,
            scope,
            node: node.id(),
            range: node.byte_range(),
            body,
            is_member,
            is_field,
            is_file_scoped: node.kind() == "file_scoped_namespace_declaration",
        })
    }

    fn of(&self, node: Node) -> &'a str {
        &self.text[node.byte_range()]
    }

    /// Whether the modifiers before the name make a field a constant.
    fn is_constant_field(&self, start: usize, name: usize) -> bool {
        let words = self.text[start..name].split(|c: char| !c.is_alphanumeric());
        let words: Vec<&str> = words.collect();
        let has = |word| words.contains(&word);
        has("constexpr")
            || (has("const") && self.language == Language::CSharp)
            || (has("static") && (has("const") || has("readonly") || has("final")))
    }

    fn plain_name(&self, kind: Kind, name: &str) -> String {
        match kind {
            Kind::Namespace => collapse(name)
                .trim_matches(['"', '\''])
                .replace(". ", ".")
                .replace('.', "::"),
            Kind::Destructor => format!("~{name}"),
            Kind::Type if self.language == Language::Python => {
                name.split('[').next().unwrap_or_default().trim().to_owned()
            }
            _ if name.starts_with(['"', '\'', '`']) => {
                name.trim_matches(['"', '\'', '`']).to_owned()
            }
            _ => collapse(name),
        }
    }

    /// The name of a Rust type without references and arguments.
    fn type_name(&self, mut node: Node) -> String {
        while let ("generic_type" | "reference_type", Some(inner)) =
            (node.kind(), node.child_by_field_name("type"))
        {
            node = inner;
        }
        collapse(self.of(node))
    }

    /// `Map::Entry` for the Kotlin or Swift type `Map.Entry<K, V>?`, and `None`
    /// for types without a name.
    fn type_path(&self, mut node: Node) -> Option<String> {
        loop {
            let mut cursor = node.walk();
            let mut children = node.named_children(&mut cursor);
            if node.kind() == "user_type" {
                let parts = children.filter(|child| child.kind() == "type_identifier");
                let parts: Vec<&str> = parts.map(|part| self.of(part).trim_matches('`')).collect();
                return Some(parts.join("::"));
            }
            node = children.find(|child| {
                ["user_type", "nullable_type", "parenthesized_type"].contains(&child.kind())
            })?;
        }
    }

    /// `operator+` or `operator string`, from a C# declaration.
    fn operator_name(&self, node: Node) -> Option<String> {
        let mut cursor = node.walk();
        let mut children = node.children(&mut cursor);
        let keyword = children.find(|child| child.kind() == "operator")?;
        let end = node.child_by_field_name("parameters")?.start_byte();
        Some(joined_operator(&self.text[keyword.end_byte()..end]))
    }

    /// The parts of `Reader.prototype.open` or `module.exports.open`.
    fn assigned_path(&self, target: Node) -> Option<Vec<&'a str>> {
        let text = self.of(target);
        let is_name = |c: char| c.is_alphanumeric() || "_$#.".contains(c);
        if !text.chars().all(is_name) || text.starts_with("this.") {
            return None;
        }
        let path = text.strip_prefix("module.").unwrap_or(text);
        if path == "exports" {
            return Some(vec![path]);
        }
        let path = path.strip_prefix("exports.").unwrap_or(path);
        Some(
            path.split('.')
                .filter(|part| *part != "prototype")
                .collect(),
        )
    }

    /// Finds the name in a C or C++ declarator such as `*(*Reader::open)(int)`.
    fn declared(&self, mut node: Node) -> Option<Declared> {
        let mut is_function = false;
        let mut scopes = Vec::new();
        loop {
            let next = node.child_by_field_name("declarator");
            match node.kind() {
                "qualified_identifier" => {
                    if let Some(mut scope) = node.child_by_field_name("scope") {
                        if scope.kind() == "template_type" {
                            scope = scope.child_by_field_name("name")?;
                        }
                        scopes.push(collapse(self.of(scope)));
                    }
                    node = node.child_by_field_name("name")?;
                }
                "template_type" | "template_function" | "template_method" => {
                    node = node.child_by_field_name("name")?;
                }
                "operator_cast" => {
                    let end = next.map_or(node.end_byte(), |next| next.start_byte());
                    let text = &self.text[node.start_byte()..end];
                    let to = text.split_once("operator").map_or(text, |(_, to)| to);
                    return Some(Declared {
                        key: node.start_byte(),
                        name: joined_operator(to),
                        scope: scopes.join("::"),
                        is_function: true,
                    });
                }
                kind if kind.ends_with("declarator") => {
                    is_function = kind == "function_declarator"
                        || (is_function && kind == "parenthesized_declarator");
                    node = match next {
                        Some(next) => next,
                        // Parentheses, references and attributes have no field.
                        None => {
                            let mut cursor = node.walk();
                            let mut children = node.named_children(&mut cursor);
                            children.find(|child| {
                                child.kind().ends_with("declarator")
                                    || child.kind().ends_with("identifier")
                            })?
                        }
                    };
                }
                kind => {
                    let text = self.of(node);
                    let name = match kind {
                        "operator_name" => joined_operator(text.strip_prefix("operator")?),
                        "destructor_name" => text.split_whitespace().collect(),
                        _ => collapse(text),
                    };
                    return Some(Declared {
                        key: node.start_byte(),
                        name,
                        scope: scopes.join("::"),
                        is_function,
                    });
                }
            }
        }
    }

    /// Qualifies the names, from outer to inner symbols.
    fn nest(&self, found: Vec<Found>) -> Vec<Symbol> {
        struct Around {
            range: Range<usize>,
            kind: Kind,
            /// Scope of the symbols in it.
            scope: String,
            name: String,
            depth: usize,
        }
        let is_c = matches!(self.language, Language::C | Language::Cpp);
        let namespaces: HashSet<&str> = found
            .iter()
            .filter(|symbol| symbol.kind == Kind::Namespace)
            .filter_map(|symbol| symbol.name.rsplit("::").next())
            .collect();
        let mut symbols = Vec::new();
        let mut stack: Vec<Around> = Vec::new();
        for symbol in &found {
            let range = &symbol.range;
            // Two names in one statement stand side by side.
            while let Some(around) = stack.last()
                && (around.range.end <= range.start || around.range == *range)
            {
                stack.pop();
            }
            let around = stack.last();
            let around_kind = around.map(|around| around.kind);
            if (symbol.is_member && around_kind != Some(Kind::Variable))
                || (symbol.kind.is_value() && around_kind.is_some_and(Kind::is_code))
                || (is_c && symbol.kind.is_value() && around_kind == Some(Kind::Variable))
            {
                continue;
            }
            // `typedef struct node {} node;`
            if around.is_some_and(|around| {
                around.kind == Kind::Type && is_c && around.name == symbol.name
            }) {
                continue;
            }

            // In C, a type is no part of what is declared along with it.
            let is_beside = around_kind == Some(Kind::Type)
                || (is_c && around_kind.is_some_and(Kind::is_value));
            let outer_scope = match around {
                Some(around) if is_beside => around.scope.rsplit_once("::").map_or("", |(s, _)| s),
                Some(around) => &around.scope,
                None => "",
            };
            let scope = joined(outer_scope, &symbol.scope);
            let owner = match symbol.scope.rsplit("::").next() {
                Some(name) if !name.is_empty() => {
                    (is_c && !namespaces.contains(name)).then_some(name)
                }
                _ => around
                    .filter(|around| around.kind.has_methods())
                    .map(|around| around.name.as_str()),
            };
            let mut kind = symbol.kind;
            if kind == Kind::Function {
                if self.language == Language::Ruby && around.is_some() {
                    kind = Kind::Method;
                } else if let Some(owner) = owner {
                    let owner = owner.rsplit("::").next();
                    kind = if self.language != Language::Cpp {
                        Kind::Method
                    } else if symbol.name.starts_with('~') {
                        Kind::Destructor
                    } else if owner == Some(&symbol.name) {
                        Kind::Constructor
                    } else {
                        Kind::Method
                    };
                }
            }
            let name = joined(&scope, &symbol.name);
            let depth = around.map_or(0, |around| around.depth);
            let lines = self.lines_of(symbol);
            symbols.push(Symbol {
                kind,
                start: lines.start,
                end: lines.end,
                depth,
                signature: self.signature(symbol),
                is_declaration: self.is_declaration(symbol, kind),
                name: name.clone(),
            });
            let scope = match symbol.kind {
                // Members belong to the type, whatever the trait.
                Kind::Impl => {
                    let on = symbol.name.rsplit(" for ").next().unwrap_or_default();
                    joined(&scope, on)
                }
                _ if name.len() > MAX_SCOPE => scope,
                _ => name,
            };
            stack.push(Around {
                range: range.clone(),
                kind,
                scope,
                name: symbol.name.clone(),
                depth: depth + usize::from(!symbol.is_file_scoped),
            });
        }
        symbols.sort_by_key(|symbol| symbol.start);
        symbols
    }

    fn is_declaration(&self, symbol: &Found, kind: Kind) -> bool {
        let is_c = match self.language {
            Language::C | Language::Cpp => true,
            Language::TypeScript | Language::Tsx => false,
            _ => return false,
        };
        let text = &self.text[symbol.range.clone()];
        match kind {
            _ if symbol.body.is_some() => false,
            Kind::Variable => is_c && text.starts_with("extern") && !text.contains('='),
            // `typedef struct node node;`
            Kind::Type if is_c => {
                let text = text.trim_end_matches([';', ' ']);
                let mut words = text.split_whitespace().rev();
                words.next() == words.next()
            }
            kind => kind.is_code(),
        }
    }

    /// First and last line, both included.
    fn lines_of(&self, symbol: &Found) -> Range<usize> {
        let start = self.start_of(symbol);
        let mut end = if symbol.is_file_scoped {
            let line = self.line_of(symbol.key);
            self.lines
                .get(line)
                .map_or(self.text.len(), |next| next - 1)
        } else {
            self.end_of(&symbol.range)
        };
        let next_line = self.lines.get(self.line_of(end)).copied();
        let next_line = next_line.unwrap_or(self.text.len());
        // In the order of the file, as the tree was walked.
        let first = self.tails.partition_point(|tail| tail.start < end);
        let tails = self.tails[first..].iter();
        for tail in tails.take_while(|tail| tail.start < next_line) {
            end = tail.end;
        }
        self.line_of(start)..self.line_of(end.max(start + 1) - 1)
    }

    /// The end without the line break that some nodes include, and in Python
    /// without comments behind the last statement.
    fn end_of(&self, range: &Range<usize>) -> usize {
        let mut end = range.end;
        loop {
            end = range.start + self.text[range.start..end].trim_end().len();
            let after = self.above.partition_point(|extra| extra.range.end < end);
            match self.above.get(after) {
                Some(comment)
                    if self.language == Language::Python
                        && comment.range.end == end
                        && comment.range.start > range.start =>
                {
                    end = comment.range.start;
                }
                _ => return end,
            }
        }
    }

    /// Where the comments and attributes above a symbol start.
    fn start_of(&self, symbol: &Found) -> usize {
        let mut start = symbol.range.start;
        let mut position = start;
        let is_c = matches!(self.language, Language::C | Language::Cpp);
        if is_c && !symbol.kind.is_value() {
            // `typedef struct node {`: the comment above is for both.
            let before = self.before_on_line(position);
            position -= before.trim_start().len();
        }
        let mut index = self
            .above
            .partition_point(|extra| extra.range.end <= position);
        while index > 0 {
            index -= 1;
            let extra = &self.above[index];
            if extra.range.end > position {
                // A comment in an attribute.
                continue;
            }
            let end = extra.range.start + self.text[extra.range.clone()].trim_end().len();
            let gap = &self.text[end..position];
            if !gap.trim().is_empty() || gap.matches('\n').count() > 1 {
                break;
            }
            position = extra.range.start;
            if extra.attaches {
                start = position;
            }
        }
        start
    }

    fn signature(&self, symbol: &Found) -> String {
        let end = symbol.body.unwrap_or(symbol.range.end);
        let mut position = symbol.range.start;
        let mut text = String::new();
        let first = self.hidden.partition_point(|range| range.start < position);
        for hidden in &self.hidden[first..] {
            if hidden.start >= end {
                break;
            }
            if hidden.start >= position {
                text += &self.text[position..hidden.start];
                text.push(' ');
                position = hidden.end;
            }
        }
        text += self.text.get(position..end).unwrap_or_default();
        let is_long = matches!(symbol.kind, Kind::Macro | Kind::Type) || symbol.kind.is_value();
        let mut text = text.trim();
        if is_long && symbol.body.is_none() {
            text = text.lines().next().unwrap_or_default();
        }
        let text = text.trim_end_matches(['{', ' ', '\\', '\r', '\n', '\t']);
        // What follows is the value of a property.
        let text = match self.language {
            Language::Kotlin | Language::Swift if symbol.body.is_some() => {
                text.strip_suffix(" =").unwrap_or(text)
            }
            _ => text,
        };
        let ends_with_colon = self.language == Language::Python && symbol.body.is_some();
        collapse(if ends_with_colon {
            text.trim_end_matches(':')
        } else {
            text
        })
    }

    /// Number of the line that holds a byte.
    fn line_of(&self, position: usize) -> usize {
        self.lines.partition_point(|start| *start <= position)
    }

    fn before_on_line(&self, position: usize) -> &'a str {
        &self.text[self.lines[self.line_of(position) - 1]..position]
    }
}

struct Declared {
    key: usize,
    name: String,
    scope: String,
    is_function: bool,
}

fn joined(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else if name.is_empty() {
        scope.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}

/// `operator` with what follows it, spaced as usual.
fn joined_operator(to: &str) -> String {
    let to = collapse(to);
    let space = if to.starts_with(char::is_alphabetic) {
        " "
    } else {
        ""
    };
    format!("operator{space}{to}")
}

/// Puts text on one line.
fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
