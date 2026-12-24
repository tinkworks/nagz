//! The arithmetic against rustc's own sizes of generated types, and the probe and its file with the rustc of this toolchain.

use super::*;

/// A directory in cargo's target directory, where the test binary is.
fn dir(name: &str) -> PathBuf {
    let binary = std::env::current_exe().expect("the test binary");
    let dir = binary.parent().expect("its directory").join(format!("nagz-hir-layouts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a directory");
    dir
}

fn ask(name: &str, spellings: &[&str]) -> Ask {
    Ask { name: name.to_owned(), spellings: spellings.iter().map(|&s| s.to_owned()).collect() }
}

fn open(dir: &Path) -> Facts {
    Facts::open(dir, dir).expect("the toolchain")
}

#[test]
fn a_rejected_spelling_gives_way_to_the_next_and_costs_the_others_nothing() {
    let dir = dir("spellings");
    let asks = BTreeSet::from([
        ask("u8", &["u8"]),
        ask("Option<Box<u8>>", &["Option<Box<u8>>"]),
        ask("Vec<{P}>", &["Vec<{P}>"]),
        ask("Option<{P}>", &["Option<{P}>"]),
        ask("Result<u8, u64>", &["Result", "Result<u8>", "Result<u8, u64>"]),
        ask("std::Private", &["std::Private"]),
        ask("f16", &["f16"]),
        // An error in no line of the table: it is found by halves.
        ask("huge", &["[[u64; 1 << 40]; 1 << 40]"]),
    ]);
    let mut facts = open(&dir);
    facts.learn(&asks).expect("a probe");
    let pointer = size_of::<usize>() as u64;
    let is = |size, align| Some(Fact::Is { size, align });
    assert_eq!(facts.get("u8"), is(1, 1));
    assert_eq!(facts.get("Option<Box<u8>>"), is(pointer, pointer));
    assert_eq!(facts.get("Vec<{P}>"), is(3 * pointer, pointer));
    assert_eq!(facts.get("Option<{P}>"), Some(Fact::Varies));
    assert_eq!(facts.get("Result<u8, u64>"), is(size_of::<Result<u8, u64>>() as u64, align_of::<Result<u8, u64>>() as u64));
    for name in ["std::Private", "f16", "huge"] {
        assert_eq!(facts.get(name), Some(Fact::Unknown), "{name}");
    }
    // Another process with the same toolchain: what doesn't compile isn't tried again either.
    let mut later = open(&dir);
    later.learn(&asks).expect("nothing to do");
    assert_eq!((later.runs, later.probed), (0, 0));
    assert_eq!(later.types, facts.types);
    // A new type is the only one that is asked about.
    let more = asks.into_iter().chain([ask("u16", &["u16"])]).collect();
    later.learn(&more).expect("a probe");
    assert_eq!((later.runs, later.probed), (1, 1));
    std::fs::remove_dir_all(dir).expect("the directory");
}

#[test]
fn a_file_of_another_toolchain_or_a_damaged_one_is_not_believed() {
    let dir = dir("file");
    let asks = BTreeSet::from([ask("u8", &["u8"])]);
    let mut facts = open(&dir);
    facts.learn(&asks).expect("a probe");
    let text = std::fs::read_to_string(&facts.file).expect("the file");
    let wrong = [
        text.replace("rustc ", "rustc 0."),
        text.replace(&format!("\"target\": \"{}\"", facts.target), "\"target\": \"other\""),
        text.replace("\"schema\": 1", "\"schema\": 0"),
        text[..text.len() / 2].to_owned(),
        text.replace("\"u8\": [", "\"u8\": [7, "),
    ];
    for wrong in wrong {
        assert_ne!(wrong, text);
        std::fs::write(&facts.file, &wrong).expect("a file");
        let mut again = open(&dir);
        assert_eq!(again.len(), 0, "{wrong}");
        again.learn(&asks).expect("a probe");
        assert_eq!((again.probed, again.get("u8")), (1, Some(Fact::Is { size: 1, align: 1 })));
    }
    std::fs::remove_dir_all(dir).expect("the directory");
}

#[test]
fn a_probe_that_cannot_compile_at_all_is_an_error_and_nothing_is_kept() {
    let dir = dir("broken");
    let mut facts = open(&dir);
    facts.target = "no-such-target".to_owned();
    let error = facts.learn(&BTreeSet::from([ask("u8", &["u8"])])).expect_err("no such target");
    assert!(error.contains("doesn't compile"), "{error}");
    assert_eq!(facts.len(), 0);
    assert!(!facts.file.exists());
    std::fs::remove_dir_all(dir).expect("the directory");
}

/// Types made of the ones before them, in Rust and as `Layout`s.
struct Made {
    source: String,
    types: Vec<(String, Layout)>,
    state: u64,
}

impl Made {
    fn next(&mut self, n: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        usize::try_from(self.state % n as u64).expect("below n")
    }

    fn fields(&mut self, most: usize) -> (String, Vec<Layout>) {
        let count = self.next(most + 1);
        let picked: Vec<(String, Layout)> = (0..count)
            .map(|_| {
                let n = self.next(self.types.len());
                let (name, layout) = self.types[n].clone();
                match self.next(4) {
                    0 => (format!("[{name}; 3]"), layout.array(3)),
                    1 => (format!("({name}, u8)"), Layout::of_struct(&[layout, Layout::exact(1, 1)], Repr::default())),
                    _ => (name, layout),
                }
            })
            .collect();
        (picked.iter().map(|(name, _)| format!("{name},")).collect(), picked.into_iter().map(|(_, l)| l).collect())
    }

    fn add(&mut self, n: usize) {
        let name = format!("T{n}");
        let mut repr = Repr::default();
        let mut said = Vec::new();
        let layout = if self.next(2) == 0 {
            match self.next(6) {
                0 => {
                    repr.in_order = true;
                    said.push("C");
                }
                1 => {
                    repr.pack = Some(2);
                    said.push("packed(2)");
                }
                2 => {
                    repr.align = Some(32);
                    said.push("align(32)");
                }
                _ => {}
            }
            let (mut text, mut fields) = self.fields(5);
            if repr.pack.is_some() {
                // rustc takes no `repr(align)` in a packed type.
                (text, fields) = ("u64, u8, u32,".to_owned(), vec![Layout::exact(8, 8), Layout::exact(1, 1), Layout::exact(4, 4)]);
            }
            self.source += &format!("pub struct {name}({text});\n");
            Layout::of_struct(&fields, repr)
        } else {
            match self.next(6) {
                0 => {
                    (repr.in_order, repr.c) = (true, true);
                    said.push("C");
                }
                1 => {
                    repr.int = Some(2);
                    said.push("u16");
                }
                2 => {
                    repr.align = Some(16);
                    said.push("align(16)");
                }
                _ => {}
            }
            let count = 1 + self.next(5);
            let variants: Vec<(String, Vec<Layout>)> = (0..count).map(|_| self.fields(3)).collect();
            let units = variants.iter().all(|(_, fields)| fields.is_empty());
            let text: String = variants
                .iter()
                .enumerate()
                .map(|(i, (text, _))| match text.as_str() {
                    "" if units => format!("V{i} = {},", i * 300),
                    "" => format!("V{i},"),
                    _ => format!("V{i}({text}),"),
                })
                .collect();
            self.source += &format!("pub enum {name} {{ {text} }}\n");
            Layout::of_enum(&variants.into_iter().map(|(_, fields)| fields).collect::<Vec<_>>(), repr, units)
        };
        if let [said] = said[..] {
            let at = self.source.trim_end().rfind("pub ").expect("the type");
            self.source.insert_str(at, &format!("#[repr({said})] "));
        }
        self.types.push((name, layout));
    }
}

/// rustc's size and alignment of each generated type is in the range that is worked out for it. `NAGZ_HIR_SEED` makes other
/// types.
#[test]
fn what_is_worked_out_holds_what_rustc_does() {
    let leaves = ["u8", "u16", "u32", "u64", "u128", "bool", "char", "&'static u8", "String", "Option<Box<u8>>", "()"];
    let dir = dir("random");
    let mut facts = open(&dir);
    facts.learn(&leaves.iter().map(|&l| ask(l, &[l])).collect()).expect("a probe");
    let types = leaves.iter().map(|&l| match facts.get(l) {
        Some(Fact::Is { size, align }) => (l.to_owned(), Layout::exact(size, align)),
        other => panic!("{l}: {other:?}"),
    });
    let seed = std::env::var("NAGZ_HIR_SEED").map_or(1, |s| s.parse::<u64>().expect("a number"));
    let mut made = Made { source: String::new(), types: types.collect(), state: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) };
    (0..600).for_each(|n| made.add(n));
    let rows: String = made.types.iter().map(|(name, _)| format!("(size_of::<{name}>(), align_of::<{name}>()),\n")).collect();
    let text = format!(
        "#![allow(warnings)]\n{}static T: &[(usize, usize)] = &[\n{rows}];\nfn main() {{ for (s, a) in T {{ println!(\"{{s}} {{a}}\") }} }}\n",
        made.source
    );
    let (main, bin) = (dir.join("random.rs"), dir.join("random"));
    std::fs::write(&main, text).expect("a file");
    output(Command::new(&facts.rustc).arg("--edition=2024").arg("-o").arg(&bin).arg(&main)).expect("it compiles");
    let printed = output(&mut Command::new(&bin)).expect("it runs");
    let mut exact = 0;
    assert_eq!(printed.lines().count(), made.types.len());
    for ((name, layout), line) in made.types.iter().zip(printed.lines()) {
        let (size, align) = line.split_once(' ').expect("two numbers");
        let (size, align): (u64, u64) = (size.parse().expect("a size"), align.parse().expect("an alignment"));
        let holds = |(least, greatest): (u64, u64), n: u64| least <= n && n <= greatest;
        assert!(holds(layout.size, size) && holds(layout.align, align), "{name}: {size}, {align} against {layout:?}\n{}", made.source);
        exact += usize::from(layout.size.0 == layout.size.1);
    }
    // Ranges that hold everything would pass too.
    assert!(exact > 100, "only {exact} are exact");
    std::fs::remove_dir_all(dir).expect("the directory");
}
