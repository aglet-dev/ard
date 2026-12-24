//! Finds the parts of a function that is too long to be read whole.
//!
//! One set of rules serves every language. A part is a call, a control
//! structure or one of its branches, a closure, or a JSX element that takes
//! several lines. It is named by the line it starts on. What it takes to be
//! listed grows with the function, so the list stays short.

use std::collections::HashSet;
use std::ops::Range;

use tree_sitter::Node;

/// A function from this many lines on is long.
pub const LONG: usize = 100;
/// Shorter parts are not listed.
const MIN_LINES: usize = 10;
/// Parts from this many lines on are taken apart themselves.
const MIN_SPLIT: usize = 50;
/// Parts nested deeper are left whole.
const MAX_DEPTH: usize = 8;
/// Characters of a label.
const MAX_LABEL: usize = 80;

/// Tokens that start a control structure or a branch, in any language.
const CONTROL: [&str; 30] = [
    "if",
    "elif",
    "elsif",
    "else",
    "unless",
    "for",
    "foreach",
    "while",
    "until",
    "loop",
    "repeat",
    "do",
    "when",
    "switch",
    "match",
    "case",
    "default",
    "select",
    "try",
    "catch",
    "except",
    "rescue",
    "finally",
    "ensure",
    "begin",
    "with",
    "using",
    "lock",
    "synchronized",
    "guard",
];

#[derive(Debug, Clone)]
pub struct Block {
    pub name: String,
    pub label: String,
    /// First and last line.
    pub lines: Range<usize>,
    pub range: Range<usize>,
    /// Number of blocks around it.
    pub depth: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Control,
    Branch,
    Call,
    Closure,
    Element,
}

fn form(node: Node) -> Option<Form> {
    Some(match node.kind() {
        "call_expression"
        | "call"
        | "constructor_expression"
        | "invocation_expression"
        | "macro_invocation"
        | "method_invocation"
        | "new_expression"
        | "object_creation_expression" => Form::Call,
        "anonymous_function"
        | "anonymous_method_expression"
        | "arrow_function"
        | "closure_expression"
        | "func_literal"
        | "function_expression"
        | "lambda"
        | "lambda_expression"
        | "lambda_literal"
        | "object_literal" => Form::Closure,
        "case_item"
        | "match_arm"
        | "switch_block_statement_group"
        | "switch_entry"
        | "switch_rule"
        | "when_entry" => Form::Branch,
        "jsx_element" | "jsx_self_closing_element" => Form::Element,
        _ => {
            let first = node.child(0)?;
            if first.is_named() || !CONTROL.contains(&first.kind()) {
                return None;
            }
            Form::Control
        }
    })
}

/// The parts of the symbol at `whole`, in no particular order. `nested` are the
/// symbols in it, which are listed on their own. A value has parts only if there
/// is code in it: a table of constructor calls is better read by lines.
pub fn blocks(
    root: Node,
    text: &str,
    whole: Range<usize>,
    nested: &HashSet<Range<usize>>,
    is_value: bool,
) -> Vec<Block> {
    let Some(around) = root.descendant_for_byte_range(whole.start, whole.end) else {
        return Vec::new();
    };
    let first_row = text[..whole.start].matches('\n').count();
    let rows = text[whole.clone()].matches('\n').count() + 1;
    let min_rows = MIN_LINES.max(rows / 40);
    let split_rows = MIN_SPLIT.max(rows / 8);

    let mut finder = BlockFinder {
        text,
        min_rows,
        split_rows,
        tasks: Vec::new(),
        found: Vec::new(),
        has_code: false,
    };
    let mut cursor = root.walk();
    let place = Place {
        row: first_row,
        depth: 0,
        is_done: false,
    };
    let children = around.children(&mut cursor);
    let children: Vec<Node> = children
        .filter(|child| child.start_byte() < whole.end && child.end_byte() > whole.start)
        .collect();
    finder.plan(&children, place);
    while let Some((node, place)) = finder.tasks.pop() {
        // Looks on in a value only to learn whether there is code in it.
        if nested.contains(&node.byte_range()) || (place.is_done && !is_value) {
            continue;
        }
        let children: Vec<Node> = node.children(&mut cursor).collect();
        finder.visit(node, &children, place);
    }
    if is_value && !finder.has_code {
        finder.found.clear();
    }
    finder.found
}

/// What is around a node.
#[derive(Clone, Copy)]
struct Place {
    /// Where the block around it starts: a line is listed once.
    row: usize,
    depth: usize,
    /// In a block that is short enough.
    is_done: bool,
}

struct BlockFinder<'a, 't> {
    text: &'a str,
    min_rows: usize,
    split_rows: usize,
    tasks: Vec<(Node<'t>, Place)>,
    found: Vec<Block>,
    has_code: bool,
}

impl<'t> BlockFinder<'_, 't> {
    fn plan(&mut self, nodes: &[Node<'t>], place: Place) {
        for node in nodes {
            let rows = node.end_position().row + 1 - node.start_position().row;
            if rows >= self.min_rows {
                self.tasks.push((*node, place));
            }
        }
    }

    fn visit(&mut self, node: Node<'t>, children: &[Node<'t>], place: Place) {
        if children.is_empty() {
            return;
        }
        let form = form(node);
        self.has_code |= form.is_some_and(|form| form != Form::Call);
        let Some(form) = form.filter(|_| !place.is_done) else {
            self.plan(children, place);
            return;
        };
        let start = own_start(node, form);
        if form == Form::Call && start.start_byte() > node.start_byte() {
            // A chain is a row of blocks: what is before the last call is
            // beside it.
            let (before, own) = children.split_at(1);
            self.plan(before, place);
            self.add(node, form, start, node, own, place);
            return;
        }
        let is_if = matches!(children[0].kind(), "if" | "elif" | "elsif" | "unless");
        let is_else =
            |child: &Node| ["else", "else_clause", "elif_clause", "elsif"].contains(&child.kind());
        let other = children[1..].iter().position(is_else).map(|at| at + 1);
        let Some(at) = other.filter(|_| form == Form::Control && is_if) else {
            self.add(node, form, start, node, children, place);
            return;
        };
        // So are the branches of a condition.
        let (own, others) = children.split_at(at);
        self.add(node, form, start, own[at - 1], own, place);
        if others[0].child_count() > 0 || is_else_if(others) {
            self.plan(others, place);
        } else {
            self.add(others[0], form, others[0], node, others, place);
        }
    }

    /// Lists a part from one node to the end of another, if it is long enough
    /// and starts on a line of its own, and plans what is in it.
    fn add(
        &mut self,
        node: Node<'t>,
        form: Form,
        start: Node<'t>,
        last: Node<'t>,
        inside: &[Node<'t>],
        place: Place,
    ) {
        let row = start.start_position().row;
        let end = last_row(last, self.text) + 1;
        let rows = end.saturating_sub(row);
        if rows >= self.min_rows && row != place.row && !is_else_if(inside) {
            let label = label(&header(self.text, start.start_byte(), form));
            // The closure behind a call says nothing that the call does not.
            if !label.is_empty() && !(form == Form::Closure && label.starts_with('{')) {
                self.found.push(Block {
                    name: name(node, form, self.text).unwrap_or_else(|| first_word(&label)),
                    label,
                    lines: row + 1..end,
                    range: start.start_byte()..last.end_byte(),
                    depth: place.depth,
                });
                let place = Place {
                    row,
                    depth: place.depth + 1,
                    is_done: rows < self.split_rows || place.depth + 1 >= MAX_DEPTH,
                };
                self.plan(inside, place);
                return;
            }
        }
        self.plan(inside, place);
    }
}

/// Whether this is `else if`, and so the next condition of a chain.
fn is_else_if(nodes: &[Node]) -> bool {
    let Some((first, others)) = nodes.split_first() else {
        return false;
    };
    if first.kind() != "else" || first.child_count() > 0 {
        return false;
    }
    let next = others
        .iter()
        .find(|node| node.is_named() && !node.is_extra());
    next.is_some_and(|node| {
        let node = match node.kind() {
            "control_structure_body" => node.child(0).unwrap_or(*node),
            _ => *node,
        };
        node.child(0)
            .is_some_and(|first| first.kind() == "if" && !first.is_named())
    })
}

/// Where the part of a node begins that is its own: for `.sheet { }` behind
/// `VStack { }`, at `.sheet`.
fn own_start(mut node: Node, form: Form) -> Node {
    if form != Form::Call {
        return node;
    }
    while let Some(before) = node.child(0) {
        if before.start_position().row == before.end_position().row {
            break;
        }
        // Java and Ruby name the method beside the receiver, others in it.
        let name = node
            .child_by_field_name("name")
            .or_else(|| node.child_by_field_name("method"));
        if let Some(name) = name.filter(|name| name.start_byte() > before.start_byte()) {
            return name;
        }
        match before.kind() {
            "navigation_expression"
            | "member_expression"
            | "member_access_expression"
            | "field_expression"
            | "selector_expression"
            | "attribute"
            | "scoped_identifier" => {
                let last = before.child_count().saturating_sub(1);
                return before.child(last).unwrap_or(node);
            }
            // `f(a) { }` can be a call of `f(a)`.
            "call_expression" | "call" | "invocation_expression" => node = before,
            _ => break,
        }
    }
    node
}

fn name(node: Node, form: Form, text: &str) -> Option<String> {
    let of = |node: Node| &text[node.byte_range()];
    let named = match form {
        Form::Control => return Some(node.child(0).unwrap_or(node).kind().to_owned()),
        Form::Branch | Form::Closure => return None,
        Form::Element => node
            .child_by_field_name("name")
            .or_else(|| node.child(0)?.child_by_field_name("name")),
        Form::Call => {
            let mut callee = node;
            while matches!(
                callee.kind(),
                "call_expression" | "call" | "invocation_expression"
            ) {
                let fields = ["name", "method", "function"];
                let field = fields
                    .iter()
                    .find_map(|name| callee.child_by_field_name(name));
                callee = field.or_else(|| callee.child(0))?;
            }
            let fields = ["name", "macro", "constructor", "type"];
            let field = fields
                .iter()
                .find_map(|name| callee.child_by_field_name(name));
            Some(field.unwrap_or(callee))
        }
    }?;
    // The last part of `state.events.collect` or `Box<T>`.
    let text = of(named).trim_end_matches(['?', '!']);
    let text = text.split_once('<').map_or(text, |(name, _)| name);
    let start = text.rfind(|c: char| !is_word(c)).map_or(0, |at| {
        at + text[at..].chars().next().map_or(0, char::len_utf8)
    });
    let name = &text[start..];
    (!name.is_empty()).then(|| name.to_owned())
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The name in `val onSend = {`, `topBar = {` and the like.
fn first_word(label: &str) -> String {
    let skipped = ["val", "var", "let", "const", "return", "await", "try"];
    let mut words = label.split(|c| !is_word(c)).filter(|word| !word.is_empty());
    let word = words.find(|word| !skipped.contains(word));
    word.unwrap_or(label).to_owned()
}

/// The line at a position, and more if a condition goes on below.
fn header(text: &str, position: usize, form: Form) -> String {
    let start = text[..position].rfind('\n').map_or(0, |at| at + 1);
    let mut lines = text[start..].lines();
    let mut header = lines.next().unwrap_or_default().trim().to_owned();
    let goes_on = |line: &str| {
        ["(", "[", ",", "&&", "||", "case"]
            .iter()
            .any(|end| line.ends_with(end))
    };
    while matches!(form, Form::Control | Form::Branch)
        && goes_on(&header)
        && header.len() < MAX_LABEL
        && let Some(line) = lines.next()
    {
        if !header.ends_with(['(', '[']) {
            header.push(' ');
        }
        header += line.trim();
    }
    header
}

/// The line without what ends the part before it and what opens this one.
fn label(line: &str) -> String {
    let closing = |c: char| c.is_whitespace() || "})],;?".contains(c);
    let mut line = line.trim_start_matches(closing).trim_end();
    // With the parameters of a closure: `{ padding ->`.
    if let Some(at) = line.rfind('{')
        && at > 0
        && !line[at..].contains('}')
    {
        line = &line[..at];
    }
    let opening = |c: char| c.is_whitespace() || "{([:=".contains(c);
    let line = line.trim_end_matches(opening);
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.char_indices().nth(MAX_LABEL) {
        Some((end, _)) => format!("{}...", words[..end].trim_end()),
        None => words,
    }
}

/// The last line with text of the node, from 0. Some nodes include the space
/// behind them.
pub fn last_row(node: Node, text: &str) -> usize {
    let text = &text[node.byte_range()];
    let space = &text[text.trim_end().len()..];
    node.end_position().row - space.matches('\n').count()
}
