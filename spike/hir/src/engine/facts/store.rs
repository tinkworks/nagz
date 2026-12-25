//! The index as bytes: a version, every string once, the parts in order, and a checksum. Anything that doesn't read back
//! whole is an error, never a smaller index.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::outline::{Kind, ModDecl, Outline, Unit, hash};
use super::{Fact, Index, Package, Site};
use crate::engine::Lint;

/// Changes with the format, and with what a fact or an outline means.
const MAGIC: &[u8] = b"nagz type facts 2\n";

#[derive(Default)]
struct Writer<'a> {
    out: Vec<u8>,
    strings: Vec<&'a str>,
    numbers: HashMap<&'a str, u64>,
}

impl<'a> Writer<'a> {
    fn number(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.out.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.out.push(n as u8);
    }

    fn count(&mut self, n: usize) {
        self.number(n as u64);
    }

    fn string(&mut self, s: &'a str) {
        let next = self.strings.len() as u64;
        let n = *self.numbers.entry(s).or_insert(next);
        if n == next {
            self.strings.push(s);
        }
        self.number(n);
    }

    fn strings(&mut self, of: impl ExactSizeIterator<Item = &'a String>) {
        self.count(of.len());
        of.for_each(|s| self.string(s));
    }

    fn print(&mut self, n: u128) {
        self.out.extend(n.to_le_bytes());
    }

    fn outline(&mut self, o: &'a Outline) {
        self.print(o.text);
        self.print(o.attributes);
        self.count(o.units.len());
        for u in &o.units {
            self.out.push(u.kind as u8);
            self.out.push(
                u8::from(u.leaks)
                    | u8::from(u.private) << 1
                    | u8::from(u.loose) << 2
                    | u8::from(u.constant) << 3
                    | u8::from(u.plain) << 4
                    | u8::from(u.silent.is_some()) << 5,
            );
            self.string(&u.key);
            self.number(u.start.into());
            self.print(u.sig);
            self.print(u.body);
            self.string(&u.inside);
            for names in [&u.defines, &u.owners, &u.self_type, &u.mentions, &u.body_mentions, &u.dotted, &u.bare, &u.rooted, &u.through] {
                self.strings(names.iter());
            }
            if let Some(names) = &u.silent {
                self.strings(names.iter());
            }
        }
        self.count(o.mods.len());
        for m in &o.mods {
            self.strings(m.files.iter());
            self.number(m.start.into());
            self.out.push(m.by_path.into());
        }
        self.count(o.includes.len());
        for (file, unit) in &o.includes {
            self.string(file);
            self.number((*unit).into());
        }
    }

    fn fact(&mut self, f: &'a Fact) {
        self.out.push(f.known.into());
        self.count(f.sites.len());
        for s in &f.sites {
            self.string(&s.root);
            self.string(&s.file);
            self.number(s.unit.into());
            self.number(s.token.into());
            self.out.push(s.lint as u8);
            self.string(&s.message);
        }
        self.count(f.reads.len());
        for &(file, unit) in &f.reads {
            self.number(file.into());
            self.number(unit.into());
        }
        self.strings(f.calls.iter());
    }
}

pub fn write(index: &Index) -> Vec<u8> {
    let mut w = Writer::default();
    w.count(index.key.len());
    for (name, value) in &index.key {
        w.string(name);
        w.string(value);
    }
    w.strings(index.always.iter());
    w.strings(index.external_traits.iter());
    w.strings(index.external_macros.iter());
    w.count(index.packages.len());
    for package in &index.packages {
        w.string(&package.dir);
        w.count(package.names.len());
        for (name, to) in &package.names {
            w.string(name);
            w.count(to.len());
            to.iter().for_each(|&n| w.number(n.into()));
        }
        w.count(package.sees.len());
        package.sees.iter().for_each(|&n| w.number(n.into()));
    }
    w.count(index.includes.len());
    for (file, print) in &index.includes {
        w.string(file);
        w.print(*print);
    }
    w.count(index.files.len());
    for (path, outline) in &index.files {
        w.string(path);
        w.outline(outline);
    }
    w.count(index.facts.len());
    for (path, facts) in &index.facts {
        w.string(path);
        w.count(facts.len());
        facts.iter().for_each(|f| w.fact(f));
    }
    let mut out = MAGIC.to_vec();
    let mut table = Writer::default();
    table.count(w.strings.len());
    for s in &w.strings {
        table.count(s.len());
        table.out.extend(s.as_bytes());
    }
    out.extend(table.out);
    out.extend(w.out);
    out.extend(hash([&out]).to_le_bytes());
    out
}

struct Reader<'a> {
    rest: &'a [u8],
    strings: Vec<&'a str>,
}

const SHORT: &str = "it ends too early";

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self.rest.split_at_checked(n).ok_or(SHORT)?;
        self.rest = rest;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn number(&mut self) -> Result<u64, String> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            n |= u64::from(byte & 0x7f).checked_shl(shift).ok_or("a number is too large")?;
            if byte & 0x80 == 0 {
                return Ok(n);
            }
        }
        Err("a number is too large".into())
    }

    fn small(&mut self) -> Result<u32, String> {
        u32::try_from(self.number()?).map_err(|e| e.to_string())
    }

    /// A list, each item of which takes a byte at least: a damaged length fails before it is allocated.
    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Result<T, String>) -> Result<Vec<T>, String> {
        let n = usize::try_from(self.number()?).map_err(|e| e.to_string())?;
        if n > self.rest.len() {
            return Err(SHORT.into());
        }
        (0..n).map(|_| one(self)).collect()
    }

    fn string(&mut self) -> Result<String, String> {
        let n = usize::try_from(self.number()?).map_err(|e| e.to_string())?;
        Ok((*self.strings.get(n).ok_or("a string is missing")?).to_owned())
    }

    fn strings(&mut self) -> Result<Vec<String>, String> {
        self.list(Reader::string)
    }

    fn print(&mut self) -> Result<u128, String> {
        Ok(u128::from_le_bytes(self.take(16)?.try_into().map_err(|_| SHORT)?))
    }

    fn unit(&mut self) -> Result<Unit, String> {
        let kind = self.byte()?;
        let kind = *Kind::ALL.get(usize::from(kind)).ok_or("an unknown kind of item")?;
        let flags = self.byte()?;
        Ok(Unit {
            kind,
            leaks: flags & 1 != 0,
            private: flags & 2 != 0,
            loose: flags & 4 != 0,
            constant: flags & 8 != 0,
            plain: flags & 16 != 0,
            key: self.string()?,
            start: self.small()?,
            sig: self.print()?,
            body: self.print()?,
            inside: self.string()?,
            defines: self.strings()?,
            owners: self.strings()?,
            self_type: self.strings()?,
            mentions: self.strings()?,
            body_mentions: self.strings()?,
            dotted: self.strings()?,
            bare: self.strings()?,
            rooted: self.strings()?,
            through: self.strings()?,
            silent: if flags & 32 != 0 { Some(self.strings()?) } else { None },
        })
    }

    fn outline(&mut self) -> Result<Outline, String> {
        Ok(Outline {
            text: self.print()?,
            attributes: self.print()?,
            units: self.list(Reader::unit)?,
            mods: self.list(|r| Ok(ModDecl { files: r.strings()?, start: r.small()?, by_path: r.byte()? != 0 }))?,
            includes: self.list(|r| Ok((r.string()?, r.small()?)))?,
        })
    }

    fn fact(&mut self) -> Result<Fact, String> {
        let site = |r: &mut Self| {
            Ok(Site {
                root: r.string()?,
                file: r.string()?,
                unit: r.small()?,
                token: r.small()?,
                lint: *Lint::ALL.get(usize::from(r.byte()?)).ok_or("an unknown lint")?,
                message: r.string()?,
            })
        };
        Ok(Fact {
            known: self.byte()? != 0,
            sites: self.list(site)?,
            reads: self.list(|r| Ok((r.small()?, r.small()?)))?,
            calls: self.strings()?,
        })
    }
}

pub fn read(bytes: &[u8]) -> Result<Index, String> {
    let body = bytes.strip_prefix(MAGIC).ok_or("it isn't an index of this version")?;
    let (body, sum) = body.split_last_chunk::<16>().ok_or(SHORT)?;
    if hash([&bytes[..bytes.len() - 16]]) != u128::from_le_bytes(*sum) {
        return Err("it is damaged: its checksum is another".into());
    }
    let mut r = Reader { rest: body, strings: Vec::new() };
    r.strings = r.list(|r| {
        let n = usize::try_from(r.number()?).map_err(|e| e.to_string())?;
        std::str::from_utf8(r.take(n)?).map_err(|e| e.to_string())
    })?;
    let index = Index {
        key: r.list(|r| Ok((r.string()?, r.string()?)))?.into_iter().collect(),
        always: r.strings()?,
        external_traits: r.strings()?.into_iter().collect(),
        external_macros: r.strings()?.into_iter().collect(),
        packages: r.list(|r| {
            let name = |r: &mut Reader<'_>| Ok((r.string()?, r.list(Reader::small)?.into_iter().collect()));
            Ok(Package { dir: r.string()?, names: r.list(|r| name(r))?.into_iter().collect(), sees: r.list(Reader::small)? })
        })?,
        includes: r.list(|r| Ok((r.string()?, r.print()?)))?.into_iter().collect(),
        files: r.list(|r| Ok((r.string()?, Arc::new(r.outline()?))))?.into_iter().collect(),
        facts: r.list(|r| Ok((r.string()?, r.list(Reader::fact)?)))?.into_iter().collect::<BTreeMap<_, _>>(),
    };
    if !r.rest.is_empty() {
        return Err("it has more than an index".into());
    }
    let units = |path: &str| index.files.get(path).map_or(0, |o| o.units.len());
    let files: Vec<usize> = index.files.values().map(|o| o.units.len()).collect();
    let read = |&(f, u): &(u32, u32)| files.get(f as usize).is_some_and(|n| (u as usize) < *n);
    let whole = index.facts.len() == index.files.len()
        && index.facts.iter().all(|(path, facts)| facts.len() == units(path) && facts.iter().all(|f| f.reads.iter().all(read)));
    if whole { Ok(index) } else { Err("its facts aren't those of its files".into()) }
}
