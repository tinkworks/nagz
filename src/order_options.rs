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

/// Of what `source-item-ordering` can name the order.
const CATEGORIES: &[&str] = &["enum", "impl", "module", "struct", "trait"];

/// What `trait-impl-item-order` can be.
const IMPL_ORDERS: &[&str] = &["alphabetical", "trait_item_ordering", "alphabetical_or_trait_item_ordering"];

/// The texts in the list that `key` has for a `value`.
fn texts(key: &str, value: &toml::Value) -> Result<Vec<String>, String> {
    let all = value.as_array().and_then(|all| all.iter().map(|v| v.as_str().map(str::to_string)).collect());
    all.ok_or_else(|| format!("`{key}` is not a list of texts"))
}

/// The first of `names` that isn't `known` is refused.
fn all_known(key: &str, names: &[String], known: &[&str]) -> Result<(), String> {
    match names.iter().find(|name| !known.contains(&name.as_str())) {
        Some(name) => Err(format!("`{name}` in `{key}` is none of `{}`", known.join("`, `"))),
        None => Ok(()),
    }
}

/// `names` has to have each of `known` once, and nothing else.
fn each_once(key: &str, names: &[String], known: &[&str]) -> Result<(), String> {
    all_known(key, names, known)?;
    match known.iter().find(|name| names.iter().filter(|n| n == *name).count() != 1) {
        Some(name) => Err(format!("`{key}` doesn't have `{name}` once")),
        None => Ok(()),
    }
}

impl OrderOptions {
    /// Take the keys of a parsed `clippy.toml` that are about this lint.
    ///
    /// # Errors
    /// Clippy refuses a value, whether the lint is on or not. What it refuses only where the lint is on is
    /// [`OrderOptions::unknown_group`].
    pub(crate) fn apply(&mut self, doc: &toml::Table) -> Result<(), String> {
        let key = "source-item-ordering";
        if let Some(value) = doc.get(key) {
            let of = texts(key, value)?;
            all_known(key, &of, CATEGORIES)?;
            if let Some((_, twice)) = of.iter().enumerate().find(|(at, name)| of[..*at].contains(name)) {
                return Err(format!("`{key}` has `{twice}` more than once"));
            }
            self.of = Some(of);
        }
        let key = "module-item-order-groupings";
        if let Some(value) = doc.get(key) {
            let not_groups = || format!("`{key}` is not a list of `[\"name\", [\"kind\", ..]]`");
            let group = |value: &toml::Value| match value.as_array().map(Vec::as_slice) {
                Some([name, kinds]) => {
                    Ok((name.as_str().ok_or_else(not_groups)?.to_string(), texts(key, kinds).map_err(|_| not_groups())?))
                }
                _ => Err(not_groups()),
            };
            let groups = value.as_array().ok_or_else(not_groups)?.iter().map(group).collect::<Result<Vec<_>, _>>()?;
            let configured: Vec<String> = groups.iter().flat_map(|(_, kinds)| kinds).cloned().collect();
            let known: Vec<&str> = GROUPS.iter().flat_map(|(_, kinds)| *kinds).copied().collect();
            each_once(key, &configured, &known)?;
            // rustfmt sorts them.
            if groups.iter().any(|(_, kinds)| kinds.len() > 1 && kinds.iter().any(|kind| kind == "use")) {
                return Err(format!("the group of `{key}` with `use` has other kinds too"));
            }
            self.groups = groups;
        }
        let key = "module-items-ordered-within-groupings";
        match doc.get(key) {
            Some(toml::Value::String(all)) if all == "all" => self.sorted = Sorted::All,
            Some(toml::Value::String(none)) if none == "none" => self.sorted = Sorted::Only(Vec::new()),
            Some(list) => {
                let names = texts(key, list).map_err(|_| format!("`{key}` is not `all`, `none` or a list of texts"))?;
                self.sorted = Sorted::Only(names);
            }
            None => {}
        }
        let key = "trait-assoc-item-kinds-order";
        if let Some(value) = doc.get(key) {
            let kinds = texts(key, value)?;
            each_once(key, &kinds, KINDS)?;
            self.kinds = kinds;
        }
        let key = "trait-impl-item-order";
        if let Some(value) = doc.get(key) {
            let order = value.as_str().ok_or_else(|| format!("`{key}` is not a text"))?;
            all_known(key, &[order.to_string()], IMPL_ORDERS)?;
            self.as_in_the_trait = order != "alphabetical";
        }
        Ok(())
    }

    /// Why clippy refuses `module-items-ordered-within-groupings` where the lint is on, and only there: it names a group that there isn't.
    pub(crate) fn unknown_group(&self) -> Option<String> {
        let Sorted::Only(names) = &self.sorted else { return None };
        let known: Vec<&str> = self.groups.iter().map(|(name, _)| name.as_str()).collect();
        all_known("module-items-ordered-within-groupings", names, &known).err()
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
        options.apply(&text.parse().expect("TOML")).expect("clippy takes it");
        options
    }

    /// Every kind but `use` and `fn`, as `clippy.toml` has them.
    const REST: &str = "\"extern_crate\", \"mod\", \"foreign_mod\", \"macro\", \"global_asm\", \"static\", \"const\", \"ty_alias\", \"enum\", \
                        \"struct\", \"union\", \"trait\", \"trait_alias\", \"impl\", \"test_binder_constraints\"";

    #[test]
    fn each_key_is_read() {
        let usual = OrderOptions::default();
        assert_eq!((usual.group_of("mod"), usual.group_of("use"), usual.group_of("fn")), ((0, false), (1, false), (6, false)));
        assert_eq!((usual.is_ordered("enum"), usual.printed().as_str()), (true, "[Const, Type, Fn]"));
        let set = options(&format!(
            "source-item-ordering = [\"enum\"]\nmodule-item-order-groupings = [[\"a\", [\"fn\"]], [\"b\", [\"use\"]], [\"c\", [{REST}]]]\n\
             module-items-ordered-within-groupings = [\"b\"]\ntrait-assoc-item-kinds-order = [\"fn\", \"type\", \"const\"]\n\
             trait-impl-item-order = \"trait_item_ordering\"",
        ));
        assert_eq!((set.is_ordered("enum"), set.is_ordered("impl")), (true, false));
        assert_eq!((set.group_of("fn"), set.group_of("use")), ((0, false), (1, true)));
        assert_eq!((set.place_of("fn"), set.printed().as_str(), set.as_in_the_trait), (0, "[Fn, Type, Const]", true));
        assert_eq!(options("module-items-ordered-within-groupings = \"all\"").group_of("fn"), (6, true));
    }

    /// Each as clippy 0.1.100 answers it, with the lint off.
    #[test]
    fn what_clippy_refuses_is_refused() {
        let groups = |more: &str| format!("module-item-order-groupings = [[\"u\", [\"use\"]], [\"a\", [{REST}]]{more}]");
        for text in [
            "source-item-ordering = []",
            "source-item-ordering = [\"enum\", \"impl\", \"module\", \"struct\", \"trait\"]",
            &groups(", [\"b\", [\"fn\"]]"),
            &groups(", [\"b\", [\"fn\"]], [\"b\", []]"),
            "module-items-ordered-within-groupings = [\"modules\", \"modules\"]",
            "module-items-ordered-within-groupings = \"none\"",
            "trait-impl-item-order = \"alphabetical\"",
            "trait-impl-item-order = \"alphabetical_or_trait_item_ordering\"",
        ] {
            assert_eq!(options(text).unknown_group(), None, "{text}");
        }
        for text in [
            "source-item-ordering = [\"enums\"]",
            "source-item-ordering = [\"enum\", \"enum\"]",
            "source-item-ordering = [1]",
            "module-item-order-groupings = [[\"a\", [\"fn\"]]]",
            &groups(""),
            &groups(", [\"b\", [\"fn\"]], [\"c\", [\"fn\"]]"),
            &groups(", [\"b\", [\"fn\"]], [\"c\", [\"fns\"]]"),
            &groups(", [\"b\", [\"fn\"]], [\"c\"]"),
            &groups(", [\"b\", [\"fn\"]], [\"c\", [], []]"),
            &format!("module-item-order-groupings = [[\"a\", [\"use\", {REST}]], [\"b\", [\"fn\"]]]"),
            "module-items-ordered-within-groupings = \"nope\"",
            "module-items-ordered-within-groupings = [1]",
            "trait-assoc-item-kinds-order = [\"fn\", \"fn\", \"const\"]",
            "trait-assoc-item-kinds-order = [\"fn\", \"type\"]",
            "trait-assoc-item-kinds-order = [\"Fn\", \"type\", \"const\"]",
            "trait-impl-item-order = \"nope\"",
        ] {
            assert!(OrderOptions::default().apply(&text.parse().expect("TOML")).is_err(), "{text}");
        }
        // These two only where the lint is on.
        assert!(options("module-items-ordered-within-groupings = [\"nope\"]").unknown_group().is_some());
        let own = groups(", [\"b\", [\"fn\"]]") + "\nmodule-items-ordered-within-groupings = [\"modules\"]";
        assert!(options(&own).unknown_group().is_some());
    }
}
