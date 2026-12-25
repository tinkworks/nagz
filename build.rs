//! Lists the lints (`src/lints/`) and the families of syntax lints (`src/syntax/families/`), so that adding one is adding
//! a file: no list to edit, so no conflict between two pull requests that each add some. And hashes the sources, which
//! names the cache's entries (`nagz::FINGERPRINT`).

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out = PathBuf::from(env::var("OUT_DIR")?);
    // Cargo looks through a directory for a file that is newer. Once one path is named, it looks at no other.
    for path in SOURCES {
        println!("cargo::rerun-if-changed={path}");
    }
    println!("cargo::rustc-env=NAGZ_FINGERPRINT={:032x}", fingerprint(&root)?);
    fs::write(out.join("lints.rs"), lints(&root.join("src/lints"))?)?;
    fs::write(out.join("families.rs"), families(&root.join("src/syntax/families"))?)?;
    Ok(())
}

/// What decides a finding: the code, what it is built from and how. They are in a checkout, a tarball of one and the crate
/// on crates.io alike.
const SOURCES: &[&str] = &["Cargo.lock", "Cargo.toml", "build.rs", "src"];

/// A hash of [`SOURCES`] below `root`: the names and the bytes of the files, in the order of their names. It has nothing of
/// the machine in it, neither where `root` is nor what git made of the line ends.
pub(crate) fn fingerprint(root: &Path) -> Result<u128, Box<dyn Error>> {
    let mut files = Vec::new();
    for name in SOURCES {
        collect(root, name, &mut files)?;
    }
    files.sort();
    // FNV-1a with 128 bits: std's hasher may differ between Rust versions, and nobody is out to make two sources collide.
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    let mut add = |bytes: &[u8]| {
        for byte in bytes {
            hash = (hash ^ u128::from(*byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
        }
    };
    for name in files {
        let mut bytes = fs::read(root.join(&name)).map_err(|e| format!("{name}: {e}"))?;
        bytes.retain(|b| *b != b'\r');
        // The length says where a file ends, so that no text can move from one to the next unseen.
        add(format!("{name}\n{}\n", bytes.len()).as_bytes());
        add(&bytes);
    }
    Ok(hash)
}

/// The files of `name`, a file or a directory below `root`, by their names from there with `/` between the parts.
fn collect(root: &Path, name: &str, files: &mut Vec<String>) -> Result<(), Box<dyn Error>> {
    let path = root.join(name);
    if !path.is_dir() {
        files.push(name.to_string());
        return Ok(());
    }
    for entry in entries(&path)? {
        collect(root, &format!("{name}/{entry}"), files)?;
    }
    Ok(())
}

/// The names in a directory, in order. One that starts with a dot is the editor's or the system's.
fn entries(dir: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let name = entry?.file_name().into_string().map_err(|name| format!("{}/{}: not UTF-8", dir.display(), name.display()))?;
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The module that each entry of `dir` is, `x.rs` or `x/mod.rs`, and its file. Anything else there is an error: it would
/// be in no build, and nobody would know.
pub(crate) fn modules(dir: &Path) -> Result<Vec<(String, PathBuf)>, Box<dyn Error>> {
    let mut found = Vec::new();
    for entry in entries(dir)? {
        let path = dir.join(&entry);
        let (name, file) =
            if path.is_dir() { (entry.as_str(), path.join("mod.rs")) } else { (entry.strip_suffix(".rs").unwrap_or(""), path) };
        let named =
            name.starts_with(|c: char| c.is_ascii_lowercase()) && name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        if !named || !file.is_file() {
            return Err(format!("{}/{entry}: not `a_name.rs` or `a_name/mod.rs`, so it would be in no build", dir.display()).into());
        }
        found.push((name.to_string(), file));
    }
    Ok(found)
}

/// `needless_bool` as a variant's name: `NeedlessBool`.
fn variant(name: &str) -> String {
    let capital = |part: &str| part[..1].to_ascii_uppercase() + &part[1..];
    name.split('_').filter(|part| !part.is_empty()).map(capital).collect()
}

/// `file` as a string literal.
fn literal(file: &Path) -> Result<String, Box<dyn Error>> {
    let name = file.to_str().ok_or_else(|| format!("{}: not UTF-8", file.display()))?;
    Ok(format!("{name:?}"))
}

/// `enum Lint` and its tables, from the files of `dir`.
fn lints(dir: &Path) -> Result<String, Box<dyn Error>> {
    let (mut mods, mut variants, mut all, mut declarations) = (String::new(), String::new(), String::new(), String::new());
    for (name, file) in modules(dir)? {
        let variant = variant(&name);
        writeln!(mods, "#[path = {}]\nmod {name};", literal(&file)?)?;
        writeln!(variants, "    {variant},")?;
        writeln!(all, "        Lint::{variant},")?;
        writeln!(declarations, "    {name}::LINT,")?;
    }
    Ok(format!(
        "{mods}
/// A lint this tool ports: one for each file of `src/lints/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Lint {{
{variants}}}

impl Lint {{
    /// Every ported lint.
    pub const ALL: &'static [Lint] = &[
{all}    ];
}}

/// What the file of each lint says, in the order of [`Lint`].
const DECLARATIONS: &[Declaration] = &[
{declarations}];
"
    ))
}

/// The calls of every family of `dir`.
fn families(dir: &Path) -> Result<String, Box<dyn Error>> {
    let (mut mods, mut checks, mut matters) = (String::new(), String::new(), String::new());
    for (name, file) in modules(dir)? {
        writeln!(mods, "#[path = {}]\npub(super) mod {name};", literal(&file)?)?;
        writeln!(checks, "    {name}::check(node, config, outside, sink);")?;
        write!(matters, "{}{name}::may_matter(token)", if matters.is_empty() { "" } else { " || " })?;
    }
    Ok(format!(
        "{mods}
/// Run every family on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {{
{checks}}}

/// Can the token `token`, in a macro's arguments, be part of what a lint of a family finds? It may say yes for nothing:
/// most arguments have nothing and aren't parsed.
pub(super) fn may_matter(token: &SyntaxToken) -> bool {{
    {matters}
}}
"
    ))
}
