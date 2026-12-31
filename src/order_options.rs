//! The options of `arbitrary_source_item_ordering` in `clippy.toml`, read as clippy 1.100.1's `conf.rs` does: `source-item-ordering`,
//! `module-item-order-groupings`, `module-items-ordered-within-groupings`, `trait-assoc-item-kinds-order` and `trait-impl-item-order`.

/// The groups of a module's items when `module-item-order-groupings` says nothing, in the order that they go in.
const GROUPS: &[(&str, &[&str])] = &[
    ("modules", &["extern_crate", "mod", "foreign_mod"]),
    ("use", &["use"]),
    ("macros", &["macro"]),
    ("global_asm", &["global_asm"]),
    ("UPPER_SNAKE_CASE", &["static", "const"]),
    ("PascalCase", &["ty_alias", "enum", "struct", "union", "trait", "trait_alias", "impl", "test_binder_constraints"]),
    ("lower_snake_case", &["fn"]),
];

/// The kinds of a trait's and an `impl`'s items when `trait-assoc-item-kinds-order` says nothing, in their order.
const KINDS: &[&str] = &["const", "type", "fn"];

/// In which groups of a module the names go by the alphabet.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Sorted {
    All,
    Only(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OrderOptions {
    /// `source-item-ordering`: of what the order is looked at, `None` for everything.
    of: Option<Vec<String>>,
    /// `module-item-order-groupings`: the kinds of each group.
    groups: Vec<(String, Vec<String>)>,
    /// `module-items-ordered-within-groupings`.
    sorted: Sorted,
    /// `trait-assoc-item-kinds-order`.
    kinds: Vec<String>,
    /// `trait-impl-item-order` asks for the order that the trait has its items in, or allows it: what that is isn't known here.
    pub(crate) as_in_the_trait: bool,
}

impl Default for OrderOptions {
    fn default() -> OrderOptions {
        let owned = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        OrderOptions {
            of: None,
            groups: GROUPS.iter().map(|(name, kinds)| (name.to_string(), owned(kinds))).collect(),
            sorted: Sorted::Only(Vec::new()),
            kinds: owned(KINDS),
            as_in_the_trait: false,
        }
    }
}

/// The texts in the list `value`.
fn texts(value: &toml::Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(|v| v.as_str().map(str::to_string)).collect()
}

impl OrderOptions {
    /// Take the keys of a parsed `clippy.toml` that are about this lint. One that clippy refuses leaves what was there.
    pub(crate) fn apply(&mut self, doc: &toml::Table) {
        if let Some(of) = doc.get("source-item-ordering").and_then(texts) {
            self.of = Some(of);
        }
        let group = |value: &toml::Value| match value.as_array()?.as_slice() {
            [name, kinds] => Some((name.as_str()?.to_string(), texts(kinds)?)),
            _ => None,
        };
        let groups = doc.get("module-item-order-groupings").and_then(toml::Value::as_array);
        if let Some(groups) = groups.and_then(|all| all.iter().map(group).collect::<Option<Vec<_>>>()) {
            self.groups = groups;
        }
        match doc.get("module-items-ordered-within-groupings") {
            Some(toml::Value::String(all)) if all == "all" => self.sorted = Sorted::All,
            Some(toml::Value::String(none)) if none == "none" => self.sorted = Sorted::Only(Vec::new()),
            Some(list) => {
                if let Some(names) = texts(list) {
                    self.sorted = Sorted::Only(names);
                }
            }
            None => {}
        }
        if let Some(kinds) = doc.get("trait-assoc-item-kinds-order").and_then(texts).filter(|k| k.len() == KINDS.len()) {
            self.kinds = kinds;
        }
        if let Some(order) = doc.get("trait-impl-item-order").and_then(toml::Value::as_str) {
            self.as_in_the_trait = order != "alphabetical";
        }
    }

    /// Is the order in a `category` looked at: `enum`, `impl`, `module`, `struct` or `trait`?
    pub(crate) fn is_ordered(&self, category: &str) -> bool {
        self.of.as_ref().is_none_or(|of| of.iter().any(|c| c == category))
    }

    /// The number of the group that a module's items of this `kind` are in, and whether the names in it go by the alphabet.
    pub(crate) fn group_of(&self, kind: &str) -> (usize, bool) {
        let Some(at) = self.groups.iter().position(|(_, kinds)| kinds.iter().any(|k| k == kind)) else { return (0, false) };
        let is_sorted = match &self.sorted {
            Sorted::All => true,
            Sorted::Only(names) => names.contains(&self.groups[at].0),
        };
        (at, is_sorted)
    }

    /// Where the items of a trait of this `kind` go among the others.
    pub(crate) fn place_of(&self, kind: &str) -> usize {
        self.kinds.iter().position(|k| k == kind).unwrap_or(self.kinds.len())
    }

    /// The order of a trait's items as clippy prints it: `[Const, Type, Fn]`.
    pub(crate) fn printed(&self) -> String {
        let names: Vec<&str> = self.kinds.iter().map(|k| ["Const", "Type", "Fn"][KINDS.iter().position(|d| d == k).unwrap_or(0)]).collect();
        format!("[{}]", names.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::OrderOptions;

    fn options(text: &str) -> OrderOptions {
        let mut options = OrderOptions::default();
        options.apply(&text.parse().expect("TOML"));
        options
    }

    #[test]
    fn each_key_is_read() {
        let usual = OrderOptions::default();
        assert_eq!((usual.group_of("mod"), usual.group_of("use"), usual.group_of("fn")), ((0, false), (1, false), (6, false)));
        assert_eq!((usual.is_ordered("enum"), usual.printed().as_str()), (true, "[Const, Type, Fn]"));
        let set = options(
            "source-item-ordering = [\"enum\"]\nmodule-item-order-groupings = [[\"a\", [\"fn\"]], [\"b\", [\"mod\", \"use\"]]]\n\
             module-items-ordered-within-groupings = [\"b\"]\ntrait-assoc-item-kinds-order = [\"fn\", \"type\", \"const\"]\n\
             trait-impl-item-order = \"trait_item_ordering\"",
        );
        assert_eq!((set.is_ordered("enum"), set.is_ordered("impl")), (true, false));
        assert_eq!((set.group_of("fn"), set.group_of("use")), ((0, false), (1, true)));
        assert_eq!((set.place_of("fn"), set.printed().as_str(), set.as_in_the_trait), (0, "[Fn, Type, Const]", true));
        assert_eq!(options("module-items-ordered-within-groupings = \"all\"").group_of("fn"), (6, true));
        assert_eq!(options("source-item-ordering = [1]"), usual);
    }
}
