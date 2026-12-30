//! [`normalize`] against the kernel: generated trees of directories, files and symbolic links, and paths into them that climb.
//!
//! The kernel says which file a path names (`canonicalize`). What `normalize` makes of the path must name the same one, and by a
//! name that a listing of the tree can have: with no `..`, as [`Files::paths`] has none. A tree in memory answers for the same
//! links with code of its own ([`Store::leads`]) and must agree wherever the tree alone can say.

#![expect(clippy::unnecessary_debug_formatting, reason = "a failure quotes its paths, as a `.` or a `/` at the end matters")]

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
use tear_pbt::prelude::*;

/// What is above the tree and the tree itself: a path may climb out of one and into it again by these names.
const ABOVE: &str = "up";
const ROOT: &str = "r";

/// The parts of a path. `ROOT` and `ABOVE` are among them, so that a climb may find its way back.
const PARTS: &[&str] = &["a", "b", "c", "a", "b", "f.rs", "g.rs", "..", "..", "..", ".", ROOT, ABOVE];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
    /// Where the path is written.
    Here,
    /// The tree's root, by its absolute path.
    Root,
    /// The directory that holds [`ABOVE`], by its absolute path.
    Top,
}

/// A path: where it starts, and its parts.
#[derive(Clone, Debug)]
struct Way(From, Vec<&'static str>);

impl Way {
    fn text(&self, top: &Path) -> PathBuf {
        let start = match self.0 {
            From::Here => PathBuf::new(),
            From::Root => top.join(ABOVE).join(ROOT),
            From::Top => top.to_path_buf(),
        };
        // By hand: `PathBuf::join` would be right too, but a `.` in the middle has to stay in the text.
        let parts = self.1.join("/");
        if start.as_os_str().is_empty() { PathBuf::from(parts) } else { PathBuf::from(format!("{}/{parts}", start.display())) }
    }
}

#[derive(Clone, Debug)]
enum Entry {
    File,
    Dir,
    Link(Way),
}

/// What is made, in order: in the tree, or beside it when `beside`. One that is already there, or is under a file, is left out.
#[derive(Clone, Debug)]
struct Made {
    beside: bool,
    at: Vec<&'static str>,
    entry: Entry,
}

fn parts(of: &'static [&'static str], most: usize) -> Gen<Vec<&'static str>> {
    gens::vec(gens::one_of(of.iter().map(|p| gens::constant(*p)).collect::<Vec<_>>()), 1..=most)
}

fn way() -> Gen<Way> {
    let from = gens::one_of([From::Here, From::Here, From::Here, From::Root, From::Top].map(gens::constant));
    gens::tuple((from, parts(PARTS, 6))).map(|(from, parts)| Way(from, parts))
}

fn made() -> Gen<Made> {
    let entry = gens::one_of([gens::constant(Entry::File), gens::constant(Entry::Dir), way().map(Entry::Link), way().map(Entry::Link)]);
    let at = parts(&["a", "b", "c", "a", "b", "f.rs", "g.rs"], 3);
    gens::tuple((gens::u8_range(0..=4), at, entry)).map(|(beside, at, entry)| Made { beside: beside == 0, at, entry })
}

/// `target/tmp`, which cargo names in `CARGO_TARGET_TMPDIR` for the tests in `tests/` alone: beside what cargo writes in a target
/// directory. The tag is only in one that cargo made, not in one that a script made first.
fn tmp() -> PathBuf {
    let exe = std::env::current_exe().expect("the test's path");
    let marked = |dir: &&Path| ["CACHEDIR.TAG", ".rustc_info.json"].iter().any(|name| dir.join(name).is_file());
    exe.ancestors().find(marked).expect("a target directory").join("tmp")
}

/// A directory that goes away with this.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = tmp().join(format!("nagz-paths-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).expect("a directory");
        Scratch(std::fs::canonicalize(dir).expect("its real path"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A tree on disk, and the same one in memory.
struct World {
    top: Scratch,
    root: PathBuf,
    memory: Memory,
}

impl World {
    fn new(all: &[Made]) -> World {
        let top = Scratch::new();
        let root = top.0.join(ABOVE).join(ROOT);
        std::fs::create_dir_all(&root).expect("a directory");
        let (mut files, mut links) = (Vec::new(), Vec::new());
        for made in all {
            let inside: PathBuf = made.at.iter().collect();
            let base = if made.beside { top.0.join(ABOVE) } else { root.clone() };
            let path = base.join(&inside);
            // Nothing is made through a link: it would be elsewhere than its name says.
            let linked = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink());
            let through = path.ancestors().skip(1).take_while(|p| *p != base).any(linked);
            if through || std::fs::symlink_metadata(&path).is_ok() || std::fs::create_dir_all(path.parent().expect("a parent")).is_err() {
                continue;
            }
            match &made.entry {
                Entry::File => std::fs::write(&path, inside.to_string_lossy().as_bytes()).expect("a file"),
                Entry::Dir => std::fs::create_dir(&path).expect("a directory"),
                Entry::Link(to) => std::os::unix::fs::symlink(to.text(&top.0), &path).expect("a link"),
            }
            match &made.entry {
                _ if made.beside => {}
                Entry::File => files.push((inside, Vec::new())),
                Entry::Dir => {}
                Entry::Link(to) => links.push((inside, to.text(&top.0))),
            }
        }
        World { root, memory: Memory::with_links(files, links), top }
    }

    /// Climbs out of each directory that was made and out of where each link leads, to every name beside it: random paths seldom
    /// name what is there. A path that starts beside the tree is absolute.
    fn climbs(&self, all: &[Made]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for made in all {
            let from = if made.beside { self.top.0.join(ABOVE) } else { PathBuf::new() };
            let up = from.join(made.at.iter().collect::<PathBuf>()).join("..");
            let names = std::fs::read_dir(self.root.join(&up)).into_iter().flatten().flatten();
            out.extend(names.map(|name| up.join(name.file_name())));
        }
        out
    }

    /// Whether the kernel's way along `path`, from the root, stays in the tree, and by relative links alone: then a tree in memory
    /// can tell where it leads. `None` when it leads to nothing.
    fn stays(&self, path: &Path) -> Option<bool> {
        let mut todo: Vec<PathBuf> = steps(path).into_iter().rev().collect();
        let (mut at, mut stays, mut links) = (self.root.clone(), true, 0);
        while let Some(part) = todo.pop() {
            if part.is_absolute() {
                (at, stays) = (part, false);
                continue;
            }
            // `..` of a directory without links in its path is the one above it.
            if part == Path::new("..") {
                at.pop();
            } else if part != Path::new(".") {
                at.push(&part);
            }
            stays &= at.starts_with(&self.root);
            if let Ok(to) = std::fs::read_link(&at) {
                links += 1;
                if links > 30 {
                    return None;
                }
                at.pop();
                todo.extend(steps(&to).into_iter().rev());
            } else if !(at.is_dir() || (todo.is_empty() && at.is_file())) {
                return None;
            }
        }
        assert_eq!(std::fs::canonicalize(self.root.join(path)).ok().as_ref(), Some(&at), "this walk isn't the kernel's: {path:?}");
        Some(stays)
    }
}

/// The steps of a path, for the kernel: a `/` or a `/.` at the end asks for a directory, and `components` drops it.
fn steps(path: &Path) -> Vec<PathBuf> {
    let text = path.to_string_lossy();
    let asks = (text.ends_with('/') || text.ends_with("/.")).then(|| PathBuf::from("."));
    path.components().map(|c| c.as_os_str().into()).chain(asks).collect()
}

fn climbs(path: &Path) -> bool {
    path.components().any(|c| c == Component::ParentDir)
}

/// What is wrong with what [`normalize`] makes of the path `given`, from the root of `world`. A path to nothing has no right answer.
fn wrong(world: &World, given: &Path) -> Option<String> {
    let asked = world.root.join(given);
    let stays = world.stays(given)?;
    let real = std::fs::canonicalize(&asked).ok()?;
    let disk = Dir::new(&world.root);
    let got = normalize(&asked, &disk);
    if std::fs::canonicalize(&got).ok().as_ref() != Some(&real) {
        return Some(format!("on disk {asked:?} is {real:?}, and {got:?} isn't"));
    }
    // What a listing calls it: every link on the way is followed, and a last name is kept, link or not.
    let named = match asked.file_name() {
        Some(name) => std::fs::canonicalize(asked.parent()?).ok()?.join(name),
        None => real.clone(),
    };
    if climbs(given) && named.starts_with(&world.root) && got != named {
        return Some(format!("on disk {asked:?} is given as {got:?}, and a listing has {named:?}"));
    }
    if normalize(&got, &disk) != got {
        return Some(format!("on disk {asked:?} is given as {got:?}, and that as {:?}", normalize(&got, &disk)));
    }
    if stays && real.is_file() && given.is_relative() {
        let got = normalize(given, &world.memory);
        let real = real.strip_prefix(&world.root).ok()?;
        if climbs(&got) || world.memory.real(&got) != real || !world.memory.has(&got) || world.memory.read(&got).is_none() {
            return Some(format!("in memory {given:?} is {real:?}, and {got:?} leads to {:?}", world.memory.real(&got)));
        }
    }
    None
}

/// `NAGZ_PROPS=weekly` runs many cases at a random seed, as `tests/props` does.
fn cases(few: usize, many: usize, seed: u64) -> (usize, Option<u64>) {
    if std::env::var("NAGZ_PROPS").is_ok_and(|v| v == "weekly") { (many, None) } else { (few, Some(seed)) }
}

/// The weekly run's, at seed 5751743583271446891 (#275): `b/.` is no way to the file `b`, by a link's target neither.
#[test]
fn a_dot_after_a_file_leads_to_nothing() {
    let made = |at, entry| Made { beside: false, at: vec![at], entry };
    let link = |parts| Entry::Link(Way(From::Here, parts));
    let all = [made("b", Entry::File), made("a", link(vec!["b", "."])), made("c", link(vec!["b"])), made("g.rs", Entry::Dir)];
    let world = World::new(&all);
    for nothing in ["b/.", "b/", "a", "c/."] {
        assert_eq!(world.stays(Path::new(nothing)), None, "{nothing}");
        assert!(std::fs::canonicalize(world.root.join(nothing)).is_err(), "the kernel opens {nothing}");
    }
    for there in ["b", "c", "g.rs/.", "g.rs/", "."] {
        assert_eq!(world.stays(Path::new(there)), Some(true), "{there}");
    }
}

#[test]
fn a_path_names_the_file_that_the_kernel_opens() {
    let (runs, seed) = cases(200, 10_000, 20_261_223);
    let trees = gens::tuple((gens::vec(made(), 1..=10), gens::vec(way(), 1..=12)));
    let property = property(trees, |_cx, (all, ways): (Vec<Made>, Vec<Way>)| {
        let world = World::new(&all);
        for given in ways.iter().map(|way| way.text(&world.top.0)).chain(world.climbs(&all)) {
            if let Some(wrong) = wrong(&world, &given) {
                panic!("{wrong}");
            }
        }
    })
    .runs(runs)
    .failure_dir(tmp().join("tear-failures").to_string_lossy().into_owned())
    .slow_case_ms(None)
    .total_generation_timeout_ms(None);
    match seed {
        Some(seed) => property.seed(seed),
        None => property,
    }
    .check();
}
