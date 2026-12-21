//! `struct_field_names` (`check_fields` of `clippy_lints/src/item_name_repetitions.rs`): the fields of a struct that all
//! start or end the same, or that start or end with the name of the struct.

use super::super::{Sink, bare};
use super::bools::is_bool;
use super::reach::may_be_exported;
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::SyntaxNode;
use ra_ap_syntax::ast::{self, AstNode, HasName};

/// The fields of a struct with named fields, when there are as many as `struct-field-name-threshold`.
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(item) = ast::Struct::cast(node.clone()) else { return };
    let Some(ast::FieldList::RecordFieldList(list)) = item.field_list() else { return };
    let fields: Vec<ast::RecordField> = list.fields().collect();
    if (fields.len() as u64) < config.struct_field_name_threshold {
        return;
    }
    let exported = |f: &ast::RecordField| config.items.avoid_breaking_exported_api && may_be_exported(f.syntax());
    let Some(name) = item.name() else { return };
    let words: Vec<String> = fields.iter().map(|f| f.name().map_or_else(String::new, |n| bare(n.text()).to_string())).collect();
    name_repetition(bare(name.text()), &fields, &words, &exported, sink);
    common_affix(node, &fields, &words, &exported, sink);
}

/// Fields that start or end with the words of the struct's name.
fn name_repetition(
    name: &str,
    fields: &[ast::RecordField],
    words: &[String],
    exported: &dyn Fn(&ast::RecordField) -> bool,
    sink: &mut Sink<'_>,
) {
    let snake = to_snake_case(name);
    let item_words: Vec<&str> = snake.split('_').collect();
    for (field, text) in fields.iter().zip(words) {
        if exported(field) {
            continue;
        }
        let field_words: Vec<&str> = text.split('_').collect();
        // A field name shorter than the struct's can't hold it.
        if field_words.len() < item_words.len() {
            continue;
        }
        let at = head_start(field.syntax());
        if field_words.iter().zip(&item_words).all(|(a, b)| a == b) {
            sink(Lint::StructFieldNames, field.syntax(), at, "field name starts with the struct's name".into());
        }
        // Only if the end isn't covered by the start.
        if field_words.len() > item_words.len() && field_words.iter().rev().zip(item_words.iter().rev()).all(|(a, b)| a == b) {
            sink(Lint::StructFieldNames, field.syntax(), at, "field name ends with the struct's name".into());
        }
    }
}

/// Fields that all start, or all end, with the same words, unless they are all `bool`s.
fn common_affix(
    node: &SyntaxNode,
    fields: &[ast::RecordField],
    words: &[String],
    exported: &dyn Fn(&ast::RecordField) -> bool,
    sink: &mut Sink<'_>,
) {
    if fields.iter().any(exported) {
        return;
    }
    let Some(first) = words.first() else { return };
    let mut pre: Vec<&str> = first.split('_').collect();
    let mut post = pre.clone();
    post.reverse();
    for text in words {
        let split: Vec<&str> = text.split('_').collect();
        if split.len() == 1 {
            return;
        }
        pre = pre.into_iter().zip(&split).take_while(|(a, b)| a == *b).map(|e| e.0).collect();
        post = post.into_iter().zip(split.iter().rev()).take_while(|(a, b)| a == *b).map(|e| e.0).collect();
    }
    let prefix = pre.join("_");
    post.reverse();
    let postfix = match post.last() {
        Some(&"") => post.join("_") + "_",
        Some(_) | None => post.join("_"),
    };
    if fields.len() <= 1 {
        return;
    }
    let (what, value) = match (prefix.is_empty() || prefix.chars().all(|c| c == '_'), postfix.is_empty()) {
        (true, true) => return,
        (false, _) => ("pre", prefix),
        (true, false) => ("post", postfix),
    };
    // A struct of nothing but `bool`s is `struct_excessive_bools`'s.
    if fields.iter().all(|f| f.ty().is_some_and(|t| is_bool(&t))) {
        return;
    }
    sink(Lint::StructFieldNames, node, head_start(node), format!("all fields have the same {what}fix: `{value}`").into());
}

/// `clippy_utils::str_utils::to_snake_case`.
fn to_snake_case(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if i != 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{at, places};
    use crate::{Config, Lint};

    const L: Lint = Lint::StructFieldNames;

    #[test]
    fn fields_with_a_common_prefix_or_postfix() {
        assert_eq!(places(L, "struct S { a_x: u8, a_y: u8, a_z: u8 }"), [(1, 1)]);
        assert_eq!(places(L, "struct S { x_a: u8, y_a: u8, z_a: u8 }"), [(1, 1)]);
        assert_eq!(places(L, "struct S { a_b_x: u8, a_b_y: u8, a_b_z: u8 }"), [(1, 1)]);
        assert_eq!(places(L, "struct S { a_x: u8, a_y: u8, b_z: u8 }"), []);
        // One field without an underscore ends it, and so does a prefix of only underscores.
        assert_eq!(places(L, "struct S { a_x: u8, a_y: u8, z: u8 }"), []);
        assert_eq!(places(L, "struct S { _x: u8, _y: u8, _z: u8 }"), []);
        assert_eq!(
            places(
                L,
                "struct S { a_x: u8, a_y: u8, a_z: u8 }\n#[allow(clippy::struct_field_names)]\nstruct T { a_x: u8, a_y: u8, a_z: u8 }"
            ),
            [(1, 1)]
        );
    }

    #[test]
    fn a_struct_of_bools_is_left_to_struct_excessive_bools() {
        assert_eq!(places(L, "struct S { a_x: bool, a_y: bool, a_z: bool }"), []);
        assert_eq!(places(L, "struct S { a_x: bool, a_y: bool, a_z: u8 }"), [(1, 1)]);
    }

    #[test]
    fn fields_as_many_as_the_threshold() {
        assert_eq!(places(L, "struct S { a_x: u8, a_y: u8 }"), []);
        let two = |c: &mut Config| c.struct_field_name_threshold = 2;
        assert_eq!(at(L, two, "struct S { a_x: u8, a_y: u8 }"), [(1, 1)]);
        assert_eq!(at(L, two, "struct S { a_x: u8 }"), []);
        // Tuple and unit structs have no names.
        assert_eq!(at(L, two, "struct S(u8, u8, u8);\nstruct T;"), []);
    }

    #[test]
    fn a_field_with_the_name_of_the_struct() {
        assert_eq!(places(L, "struct Foo { foo_a: u8, b: u8, c: u8 }"), [(1, 14)]);
        assert_eq!(places(L, "struct Foo {\n    a: u8,\n    b: u8,\n    #[allow(clippy::struct_field_names)]\n    foo: u8,\n}"), []);
        assert_eq!(places(L, "struct Foo {\n    a: u8,\n    b: u8,\n    foo: u8,\n}"), [(4, 5)]);
        assert_eq!(places(L, "struct Foo { a_foo: u8, b: u8, c: u8 }"), [(1, 14)]);
        // A name of two words, the start covering the end.
        assert_eq!(places(L, "struct FooBar { foo_bar: u8, b: u8, c: u8 }"), [(1, 17)]);
        assert_eq!(places(L, "struct FooBar { foo: u8, bar: u8, c: u8 }"), []);
        assert_eq!(places(L, "struct Foo { foo_bar_foo: u8, b: u8, c: u8 }"), [(1, 14), (1, 14)]);
    }

    #[test]
    fn what_is_exported_is_left_alone() {
        let text = "pub struct Foo { pub foo_a: u8, pub b: u8, c: u8 }";
        assert_eq!(places(L, text), []);
        let breaking = |c: &mut Config| c.items.avoid_breaking_exported_api = false;
        assert_eq!(at(L, breaking, text), [(1, 18)]);
        // A field that is not `pub`, in a struct that is, is not exported.
        assert_eq!(places(L, "pub struct Foo { pub b: u8, foo_a: u8, c: u8 }"), [(1, 29)]);
        assert_eq!(places(L, "pub(crate) struct Foo { pub foo_a: u8, b: u8, c: u8 }"), [(1, 25)]);
        assert_eq!(places(L, "pub struct S { pub a_x: u8, b_y: u8, c_z: u8 }\nstruct T { pub a_x: u8, pub a_y: u8, a_z: u8 }"), [(2, 1)]);
        // In a body, nothing is exported.
        assert_eq!(places(L, "fn f() { pub struct Foo { pub foo_a: u8, b: u8, c: u8 } }"), [(1, 27)]);
    }
}
