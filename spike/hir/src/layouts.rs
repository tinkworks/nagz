//! Sizes and alignments (nagz#32): what rustc says of std's types, and the arithmetic for the types made of them.
//!
//! **The probe.** `Facts` holds the size and alignment of every std type that the index has asked for, as rustc gave them:
//! a generated program with one static table and one loop that prints it, compiled and run with the workspace's
//! toolchain and target. Nothing about std is written down here. A type that rustc rejects is tried again without the
//! others, with more of its type arguments written out, and is unknown when no spelling of it compiles.
//!
//! **Once per toolchain.** The answers are in a file of their own for each `rustc -vV` and target. Only a type that isn't
//! in it is compiled, so a change that names no new std type compiles nothing.
//!
//! **Ranges.** A struct's size follows from its fields'. An enum's depends on which values its fields never have (niches),
//! which sizes don't say: its `Layout` is a range, from no tag at all to a tag beside the largest variant.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

/// Changes with what the probe asks or how the file is written: a file of another number isn't read.
const SCHEMA: u64 = 1;

/// Stands in a name for a type that the probe can't name: one of the workspace or a type parameter.
pub const PLACEHOLDER: &str = "{P}";

/// What the probe puts in its place, one after the other. A type whose size and alignment are the same with all of them
/// doesn't depend on it (`Vec<{P}>`, `&{P}`), one where they differ does (`Option<{P}>`).
const SAMPLES: &str = "#[derive(Clone, Copy)] pub struct P0;
#[derive(Clone, Copy)] pub struct P1(pub u8);
#[derive(Clone, Copy)] pub struct P2(pub [u64; 5]);
#[derive(Clone, Copy)] #[repr(align(64))] pub struct P3(pub [u8; 64]);
#[derive(Clone, Copy)] pub enum P4 { A, B }
pub trait D {}
";
const SAMPLE_COUNT: usize = 5;

/// What rustc said of a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact {
    Is {
        size: u64,
        align: u64,
    },
    /// It depends on what stands for the placeholder.
    Varies,
    /// No spelling of it compiles outside of std: a private or unstable type.
    Unknown,
}

/// A type to ask rustc about.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ask {
    /// With every type argument: what the fact is kept under.
    pub name: String,
    /// How to write it, fewest type arguments first.
    pub spellings: Vec<String>,
}

pub struct Facts {
    root: PathBuf,
    file: PathBuf,
    rustc: PathBuf,
    toolchain: String,
    target: String,
    types: BTreeMap<String, Fact>,
    /// How often rustc ran, and for how many types.
    pub runs: usize,
    pub probed: usize,
}

impl Facts {
    /// The facts kept in `dir` for the toolchain and target that `root` is built with.
    ///
    /// # Errors
    /// The toolchain or the target can't be told.
    pub fn open(root: &Path, dir: &Path) -> Result<Facts, String> {
        let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);
        let toolchain = output(Command::new(&rustc).arg("-vV").current_dir(root))?;
        let field = |name: &str| toolchain.lines().find_map(|l| l.strip_prefix(name)).unwrap_or("unknown").to_owned();
        let target = match configured_target(root)? {
            Some(target) => target,
            None => field("host: "),
        };
        let commit = field("commit-hash: ");
        let name = format!("layouts-{}-{}-{target}.json", field("release: "), commit.get(..9).unwrap_or(&commit));
        let name = name.replace(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)), "_");
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let file = dir.join(name);
        let mut facts = Facts { root: root.to_owned(), file, rustc, toolchain, target, types: BTreeMap::new(), runs: 0, probed: 0 };
        facts.types = facts.read()?;
        Ok(facts)
    }

    pub fn get(&self, name: &str) -> Option<Fact> {
        self.types.get(name).copied()
    }

    pub fn len(&self) -> usize {
        self.types.len()
    }

    /// Asks rustc about the types among `asks` that no run asked about before, and keeps the answers.
    ///
    /// # Errors
    /// The probe can't be compiled or run at all, or the file can't be written: nothing is known of these types then.
    pub fn learn(&mut self, asks: &BTreeSet<Ask>) -> Result<(), String> {
        // One process at a time: another one may be asking the same.
        let path = self.file.with_extension("lock");
        let said = |e: std::io::Error| format!("{}: {e}", path.display());
        let lock = File::create(&path).map_err(said)?;
        lock.lock().map_err(said)?;
        self.types.extend(self.read()?);
        let new: Vec<&Ask> = asks.iter().filter(|a| !self.types.contains_key(&a.name)).collect();
        if new.is_empty() {
            return Ok(());
        }
        self.probed += new.len();
        let dir = self.file.with_extension(format!("probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let answers = self.probe(&dir, &new);
        let _ = std::fs::remove_dir_all(&dir);
        self.types.extend(answers?);
        self.write()
    }

    /// The facts in the file: none when there is no file, or when it isn't one for this toolchain and target.
    fn read(&self) -> Result<BTreeMap<String, Fact>, String> {
        let text = match std::fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(format!("{}: {e}", self.file.display())),
        };
        let kept = serde_json::from_str(&text).ok().and_then(|value| self.kept(&value));
        Ok(kept.unwrap_or_else(|| {
            eprintln!("nagz-hir: {} isn't of this toolchain and target, or is damaged: asking rustc again", self.file.display());
            BTreeMap::new()
        }))
    }

    fn kept(&self, value: &Value) -> Option<BTreeMap<String, Fact>> {
        let same = value["schema"] == SCHEMA && value["toolchain"] == *self.toolchain && value["target"] == *self.target;
        let fact = |v: &Value| match v {
            Value::String(s) if s == "varies" => Some(Fact::Varies),
            Value::String(s) if s == "unknown" => Some(Fact::Unknown),
            _ => match v.as_array()?.as_slice() {
                [size, align] => Some(Fact::Is { size: size.as_u64()?, align: align.as_u64().filter(|a| a.is_power_of_two())? }),
                _ => None,
            },
        };
        let types = value["types"].as_object().filter(|_| same)?;
        types.iter().map(|(name, v)| Some((name.clone(), fact(v)?))).collect()
    }

    fn write(&self) -> Result<(), String> {
        let fact = |f: &Fact| match f {
            Fact::Is { size, align } => json!([size, align]),
            Fact::Varies => json!("varies"),
            Fact::Unknown => json!("unknown"),
        };
        let types: serde_json::Map<String, Value> = self.types.iter().map(|(name, f)| (name.clone(), fact(f))).collect();
        let all = json!({ "schema": SCHEMA, "toolchain": self.toolchain, "target": self.target, "types": types });
        // Under the lock, and never half written for a reader.
        let new = self.file.with_extension("new");
        std::fs::write(&new, format!("{all:#}\n"))
            .and_then(|()| std::fs::rename(&new, &self.file))
            .map_err(|e| format!("{}: {e}", self.file.display()))
    }

    fn probe(&mut self, dir: &Path, asks: &[&Ask]) -> Result<Vec<(String, Fact)>, String> {
        let mut answers = Vec::new();
        // Each batch is some of the types and which of their spellings to try.
        let mut batches = vec![(asks.to_vec(), 0)];
        while let Some((asks, spelling)) = batches.pop() {
            let (mut batch, spent): (Vec<&Ask>, Vec<&Ask>) = asks.into_iter().partition(|a| spelling < a.spellings.len());
            answers.extend(spent.into_iter().map(|a| (a.name.clone(), Fact::Unknown)));
            let mut again = Vec::new();
            while !batch.is_empty() {
                let types: Vec<&str> = batch.iter().map(|a| a.spellings[spelling].as_str()).collect();
                match self.run(dir, &types)? {
                    Ran::Sizes(facts) => {
                        answers.extend(batch.iter().zip(facts).map(|(a, fact)| (a.name.clone(), fact)));
                        break;
                    }
                    Ran::Rejected(which) => {
                        let mut n = 0..;
                        let (rejected, rest) = batch.into_iter().partition(|_| n.next().is_some_and(|n| which.contains(&n)));
                        batch = rest;
                        again.extend::<Vec<&Ask>>(rejected);
                    }
                    Ran::Failed(why) => {
                        // An error in no line of the table: a type's own (it is too large, say), or everything's.
                        if !matches!(self.run(dir, &[])?, Ran::Sizes(_)) {
                            return Err(format!("the probe for std's layouts doesn't compile: {why}"));
                        }
                        if batch.len() == 1 {
                            again.append(&mut batch);
                        } else {
                            let half = batch.split_off(batch.len() / 2);
                            batches.push((half, spelling));
                        }
                    }
                }
            }
            if !again.is_empty() {
                batches.push((again, spelling + 1));
            }
        }
        Ok(answers)
    }

    /// Compiles and runs the probe for `types`.
    fn run(&mut self, dir: &Path, types: &[&str]) -> Result<Ran, String> {
        self.runs += 1;
        let (text, lines) = source(types);
        let (main, bin) = (dir.join("main.rs"), dir.join(format!("probe{}", std::env::consts::EXE_SUFFIX)));
        std::fs::write(&main, text).map_err(|e| format!("{}: {e}", main.display()))?;
        let mut rustc = Command::new(&self.rustc);
        rustc.args(["--edition=2024", "--crate-name=probe", "--error-format=json", "--target", &self.target, "-o"]);
        // In the workspace's directory, where rustup finds its toolchain.
        let out = rustc.arg(&bin).arg(&main).current_dir(&self.root).output().map_err(|e| format!("rustc: {e}"))?;
        if !out.status.success() {
            return Ok(rejected(&String::from_utf8_lossy(&out.stderr), &lines));
        }
        let text = output(&mut Command::new(&bin)).map_err(|e| format!("the probe for std's layouts ({}): {e}", self.target))?;
        let mut answers: Vec<Vec<Fact>> = vec![Vec::new(); types.len()];
        for line in text.lines() {
            let mut n = line.split(' ').map(str::parse::<u64>);
            let (Some(Ok(id)), Some(Ok(size)), Some(Ok(align))) = (n.next(), n.next(), n.next()) else {
                return Err(format!("the probe printed {line:?}"));
            };
            let slot = usize::try_from(id).ok().and_then(|id| answers.get_mut(id));
            slot.ok_or_else(|| format!("the probe printed {line:?}"))?.push(Fact::Is { size, align });
        }
        let one = |all: Vec<Fact>| {
            let first = *all.first().ok_or("the probe left out a type")?;
            Ok(if all.iter().all(|f| *f == first) { first } else { Fact::Varies })
        };
        answers.into_iter().map(one).collect::<Result<_, String>>().map(Ran::Sizes)
    }
}

enum Ran {
    /// What each type is.
    Sizes(Vec<Fact>),
    /// Which types have an error in their lines.
    Rejected(BTreeSet<usize>),
    /// It didn't compile, and no line says why.
    Failed(String),
}

/// The probe for `types`, and which of them each of its lines is about. One `println!` for each type would take rustc
/// minutes for thousands of them; a table is data.
fn source(types: &[&str]) -> (String, BTreeMap<u64, usize>) {
    let mut text = format!("#![allow(warnings)]\nextern crate alloc;\n{SAMPLES}static T: &[(usize, usize, usize)] = &[\n");
    let mut line = text.lines().count() as u64;
    let mut lines = BTreeMap::new();
    for (id, name) in types.iter().enumerate() {
        let samples = if name.contains(PLACEHOLDER) { SAMPLE_COUNT } else { 1 };
        for n in 0..samples {
            let name = name.replace(PLACEHOLDER, &format!("P{n}"));
            let _ = writeln!(text, "({id}, core::mem::size_of::<{name}>(), core::mem::align_of::<{name}>()),");
            line += 1;
            lines.insert(line, id);
        }
    }
    text.push_str("];\nfn main() { for (id, size, align) in T { println!(\"{id} {size} {align}\"); } }\n");
    (text, lines)
}

/// Which types rustc's errors are about.
fn rejected(stderr: &str, lines: &BTreeMap<u64, usize>) -> Ran {
    let errors = stderr.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|d| d["level"] == "error");
    let (mut which, mut first) = (BTreeSet::new(), None);
    for error in errors {
        let spans = error["spans"].as_array().into_iter().flatten().filter(|s| s["is_primary"] == true);
        let ours = spans.filter(|s| s["file_name"].as_str().is_some_and(|f| Path::new(f).ends_with("main.rs")));
        which.extend(ours.filter_map(|s| lines.get(&s["line_start"].as_u64()?)));
        first.get_or_insert_with(|| error["message"].as_str().unwrap_or("").to_owned());
    }
    if which.is_empty() {
        return Ran::Failed(first.unwrap_or_else(|| stderr.lines().next().unwrap_or("no message").to_owned()));
    }
    Ran::Rejected(which)
}

/// The target that cargo builds `root` for when it isn't the host.
fn configured_target(root: &Path) -> Result<Option<String>, String> {
    if let Some(target) = std::env::var("CARGO_BUILD_TARGET").ok().filter(|t| !t.is_empty()) {
        return Ok(Some(target));
    }
    // The option isn't stable; rust-analyzer asks in the same way. It fails when nothing sets the target.
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.args(["-Zunstable-options", "config", "get", "build.target", "--format", "json-value"]);
    let out = cargo.env("RUSTC_BOOTSTRAP", "1").current_dir(root).output().map_err(|e| format!("cargo: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return if why.contains("is not set") { Ok(None) } else { Err(format!("cargo config get build.target: {}", why.trim())) };
    }
    match serde_json::from_slice(&out.stdout) {
        Ok(Value::String(target)) => Ok(Some(target)),
        Ok(Value::Array(all)) if all.len() == 1 && all[0].is_string() => Ok(all[0].as_str().map(str::to_owned)),
        _ => Err("build.target names several targets: set CARGO_BUILD_TARGET to one".to_owned()),
    }
}

/// What `command` prints.
fn output(command: &mut Command) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command.output().map_err(|e| format!("{name}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{name}: {}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("{name}: {e}"))
}

/// The least and the greatest that a type's size and alignment can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub size: (u64, u64),
    pub align: (u64, u64),
}

/// What a type's `#[repr]` says.
#[derive(Clone, Copy, Debug, Default)]
pub struct Repr {
    /// `C`, or an integer on an enum: the fields stay in order.
    pub in_order: bool,
    /// `C` on an enum: the tag is a C `int`, or larger.
    pub c: bool,
    /// The size of the integer it names.
    pub int: Option<u64>,
    pub align: Option<u64>,
    pub pack: Option<u64>,
}

/// `size` rounded up to a multiple of `align`, a power of two.
fn round(size: u64, align: u64) -> u64 {
    size.checked_next_multiple_of(align).unwrap_or(u64::MAX)
}

impl Layout {
    pub fn exact(size: u64, align: u64) -> Layout {
        Layout { size: (size, size), align: (align, align) }
    }

    pub fn array(self, len: u64) -> Layout {
        Layout { size: (self.size.0.saturating_mul(len), self.size.1.saturating_mul(len)), align: self.align }
    }

    /// A struct or a tuple. rustc puts the fields in the order of their alignments, which leaves no gap between them: only
    /// the end is padded. With `repr(C)` they stay as written.
    pub fn of_struct(fields: &[Layout], repr: Repr) -> Layout {
        let end = |size: fn(&Layout) -> u64, align: fn(&Layout) -> u64| {
            let packed = |f: &Layout| align(f).min(repr.pack.unwrap_or(u64::MAX));
            let whole = fields.iter().map(packed).max().unwrap_or(1).max(repr.align.unwrap_or(1));
            let place = |at: u64, f: &Layout| if repr.in_order { round(at, packed(f)) } else { at };
            let end = fields.iter().fold(0, |at, f| place(at, f).saturating_add(size(f)));
            (round(end, whole), whole)
        };
        let (least, greatest) = (end(|f| f.size.0, |f| f.align.0), end(|f| f.size.1, |f| f.align.1));
        Layout { size: (least.0, greatest.0), align: (least.1, greatest.1) }
    }

    pub fn of_union(fields: &[Layout], repr: Repr) -> Layout {
        let each: Vec<Layout> = fields.iter().map(|f| Layout::of_struct(&[*f], repr)).collect();
        let max = |of: fn(&Layout) -> u64, none: u64| each.iter().map(of).max().unwrap_or(none);
        let align = (max(|l| l.align.0, 1), max(|l| l.align.1, 1));
        Layout { size: (round(max(|l| l.size.0, 0), align.0), round(max(|l| l.size.1, 0), align.1)), align }
    }

    /// An enum, from the fields of its variants. `numbered`: a variant has a discriminant of its own, whose value decides how
    /// large the tag is.
    pub fn of_enum(variants: &[Vec<Layout>], repr: Repr, numbered: bool) -> Layout {
        let forced = repr.c || repr.int.is_some();
        let each = Repr { in_order: forced, ..Repr::default() };
        let whole = |l: Layout| match repr.align {
            Some(a) => Layout::of_struct(&[l], Repr { align: Some(a), ..Repr::default() }),
            None => l,
        };
        match variants {
            [] => return whole(Layout::exact(0, 1)),
            [one] if !forced => return whole(Layout::of_struct(one, each)),
            _ => {}
        }
        let tag = match repr.int {
            // `u64` has an alignment of 4 on some targets.
            Some(size) => Layout { size: (size, size), align: (size.min(4), size) },
            None if repr.c || numbered || variants.len() > 256 => Layout { size: (1, 8), align: (1, 8) },
            None => Layout::exact(1, 1),
        };
        if variants.iter().all(Vec::is_empty) {
            return whole(tag);
        }
        // With an integer, each variant is a `repr(C)` struct that starts with the tag; with `C`, the tag stands before a union
        // of them.
        let first: &[Layout] = if forced && !repr.c { &[tag] } else { &[] };
        let payloads: Vec<Layout> = variants.iter().map(|fields| Layout::of_struct(&[first, fields].concat(), each)).collect();
        let payload = Layout::of_union(&payloads, Repr::default());
        whole(if repr.c {
            Layout::of_struct(&[tag, payload], each)
        } else if forced {
            payload
        } else {
            // From a niche that keeps the tag to a tag of its own in front of the variants.
            let tagged = Layout::of_struct(&[tag, payload], Repr { in_order: true, ..Repr::default() });
            Layout { size: (payload.size.0, tagged.size.1), align: (payload.align.0, tagged.align.1) }
        })
    }
}

#[cfg(test)]
mod tests;
