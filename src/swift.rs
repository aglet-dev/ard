//! Parses Swift that its grammar does not know, though it is valid.
//!
//! Where the grammar fails on one of a few known forms, the text gets a
//! stand-in of the same length and is parsed once more. So every position
//! stays what it was, and the names and signatures are taken from the original.

use tree_sitter::{InputEdit, Node, Parser, Tree};

/// Repairing one place can bring out another one behind it.
const MAX_ROUNDS: usize = 4;

/// The tree of the text, whose first tree has errors.
pub fn reparse(parser: &mut Parser, text: &str, mut tree: Tree) -> Tree {
    let mut bytes = text.as_bytes().to_vec();
    for _ in 0..MAX_ROUNDS {
        let stand_ins = stand_ins(&tree, &bytes);
        if stand_ins.is_empty() {
            break;
        }
        for (edit, stand_in) in stand_ins {
            bytes[edit.start_byte..edit.old_end_byte].copy_from_slice(&stand_in);
            tree.edit(&edit);
        }
        tree = parser
            .parse(&bytes, Some(&tree))
            .expect("nothing cancels parsing");
    }
    tree
}

fn stand_ins(tree: &Tree, text: &[u8]) -> Vec<(InputEdit, Vec<u8>)> {
    let mut found = Vec::new();
    let mut cursor = tree.walk();
    let mut nodes = vec![tree.root_node()];
    while let Some(node) = nodes.pop() {
        if let Some(stand_in) = stand_in(node, text) {
            let edit = InputEdit {
                start_byte: node.start_byte(),
                old_end_byte: node.end_byte(),
                new_end_byte: node.end_byte(),
                start_position: node.start_position(),
                old_end_position: node.end_position(),
                new_end_position: node.end_position(),
            };
            found.push((edit, stand_in));
            continue;
        }
        nodes.extend(node.children(&mut cursor).filter(|child| child.has_error()));
    }
    found
}

/// What to put in the place of a node with an error in it.
fn stand_in(node: Node, text: &[u8]) -> Option<Vec<u8>> {
    let source = &text[node.byte_range()];
    let blank = || {
        let is_break = |byte: &u8| matches!(byte, b'\n' | b'\r');
        let blank = |byte| if is_break(byte) { *byte } else { b' ' };
        Some(source.iter().map(blank).collect())
    };
    // `()` as a value, as in `{ _ in () }`: an empty array can stand anywhere.
    if (node.is_error() || matches!(node.kind(), "tuple_expression" | "pattern"))
        && let [b'(', between @ .., b')'] = source
        && between.iter().all(u8::is_ascii_whitespace)
    {
        return Some([b"[", between, b"]"].concat());
    }
    if !node.is_error() {
        return None;
    }
    // `nonisolated(unsafe) var` in a function.
    if source == b"nonisolated(unsafe)" {
        return blank();
    }
    // `{ (self: Self, change) in`: `self` as the name of a parameter.
    if source.starts_with(b"(self:") {
        return Some([b"(_elf", &source[5..]].concat());
    }
    // `@available(iOS 17, *)` above `#Preview`.
    let after = text[node.end_byte()..].trim_ascii_start();
    if source.starts_with(b"@")
        && after.starts_with(b"#")
        && node.named_child_count() == 1
        && node.named_child(0)?.kind() == "attribute"
    {
        return blank();
    }
    None
}
