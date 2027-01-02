//! An item's docs, put together from its doc comments and `#[doc = ..]` attributes as rustc does it
//! (`rustc_resolve::rustdoc` 1.100.1), and where in the source a part of them is.
//!
//! rust-analyzer has docs too (`hir_docs`), and leaves out what it can't read: an `include_str!` of a file it didn't load,
//! an unknown macro, a string with a wrong escape. Here each of those is a [`Gap`].

use ra_ap_cfg::{CfgExpr, CfgOptions};
use ra_ap_hir as hir;
use ra_ap_hir_def::macro_call_as_call_id;
use ra_ap_hir_def::nameres::MacroSubNs;
use ra_ap_hir_def::resolver::HasResolver;
use ra_ap_hir_expand::builtin::{BuiltinFnLikeExpander, EagerExpander};
use ra_ap_hir_expand::{AstId, ExpandTo, MacroCallId, MacroDefKind, resolve_span};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::SourceDatabase;
use ra_ap_syntax::ast::CommentShape;
use ra_ap_syntax::{AstNode, AstToken, Edition, SyntaxNode, TextRange, TextSize, ast};
use ra_ap_vfs::{AnchoredPath, FileId, Vfs};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

/// A file docs are in.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Source {
    File(FileId),
    /// What an `include_str!` reads: its path and its text, as rustc has it: no byte order mark, no `\r\n`.
    Included(Rc<(PathBuf, String)>),
}

/// A piece of source: rustc's `Span`.
#[derive(Clone)]
struct Place {
    source: Source,
    range: Range<usize>,
    /// Not from a macro.
    written: bool,
    /// From another crate's macro, where rustc doesn't lint.
    foreign: bool,
}

/// A doc comment or a `#[doc = ..]`: rustc's `DocFragment`.
#[derive(Clone)]
struct Fragment {
    /// `///`, not `#[doc]`.
    comment: bool,
    inner: bool,
    doc: String,
    indent: usize,
    place: Place,
}

/// Docs that can't be read.
#[derive(Clone)]
pub(super) struct Gap {
    pub(super) file: hir::HirFileId,
    pub(super) why: String,
    /// rustc can't read them either, whoever the item is for: `cargo doc` fails.
    pub(super) fatal: bool,
}

/// What links are written in: an item's docs and its deprecation notes.
#[derive(Default, Clone)]
pub(super) struct Docs {
    fragments: Vec<Fragment>,
    pub(super) text: String,
    pub(super) notes: Vec<String>,
    note_places: Vec<Place>,
    pub(super) gaps: Vec<Gap>,
}

/// The attributes that hold on `attr`, those in a `cfg_attr` one by one.
pub(super) fn metas(attr: &ast::Attr, cfg: &CfgOptions) -> Vec<ast::Meta> {
    fn each(meta: ast::Meta, cfg: &CfgOptions, out: &mut Vec<ast::Meta>) {
        match meta {
            ast::Meta::CfgAttrMeta(m) => {
                if m.cfg_predicate().is_some_and(|p| cfg.check(&CfgExpr::parse_from_ast(p)) == Some(true)) {
                    m.metas().for_each(|m| each(m, cfg, out));
                }
            }
            _ => out.push(meta),
        }
    }
    let mut out = Vec::new();
    if let Some(meta) = attr.meta() {
        each(meta, cfg, &mut out);
    }
    out
}

/// The value in `name = value`.
fn value_of(meta: &ast::Meta, name: &str) -> Option<ast::Expr> {
    let ast::Meta::KeyValueMeta(m) = meta else { return None };
    m.path().filter(|p| p.syntax().text() == name).and_then(|_| m.expr())
}

/// The text in `#[deprecated(note = "..")]`; an error for one that isn't a string.
fn note(meta: &ast::Meta) -> Option<Result<ast::String, Unread>> {
    let ast::Meta::TokenTreeMeta(m) = meta else { return None };
    m.path().filter(|p| p.syntax().text() == "deprecated")?;
    let tokens = m.token_tree()?.syntax().descendants_with_tokens().filter_map(ra_ap_syntax::NodeOrToken::into_token);
    let mut tokens = tokens.filter(|t| !t.kind().is_trivia()).skip_while(|t| t.text() != "note").skip(2);
    tokens.next().map(|t| ast::String::cast(t).ok_or_else(|| Unread { why: "not a string".into(), fatal: true }))
}

fn string(expr: &ast::Expr) -> Option<String> {
    let ast::Expr::Literal(literal) = expr else { return None };
    let ast::LiteralKind::String(s) = literal.kind() else { return None };
    s.value().ok().map(std::borrow::Cow::into_owned)
}

impl Docs {
    /// The docs written on `nodes`, an item's in order, with the names of `module`; only those before `until`.
    pub(super) fn read(
        db: &RootDatabase,
        vfs: &Vfs,
        module: hir::Module,
        nodes: &[hir::InFile<SyntaxNode>],
        until: Option<TextSize>,
    ) -> Docs {
        let krate = module.krate(db);
        let reader = Reader { db, vfs, module, krate };
        let cfg = krate.cfg(db);
        let mut docs = Docs::default();
        for node in nodes {
            let Some(owner) = ast::AnyHasAttrs::cast(node.value.clone()) else { continue };
            for attr in ast::attrs_with_doc_including_inner(&owner) {
                let start = attr.syntax().text_range().start();
                if until.is_some_and(|u| start >= u) {
                    break;
                }
                let inner = attr.kind().is_inner();
                let place = |range| reader.place(node.file_id, range, start);
                match attr {
                    ast::AnyAttr::DocComment(comment) => docs.fragments.push(Fragment {
                        comment: true,
                        inner,
                        doc: beautify(comment.text(), comment.shape()),
                        indent: 0,
                        place: place(comment.syntax().text_range()),
                    }),
                    ast::AnyAttr::Attr(attr) => {
                        for meta in metas(&attr, cfg) {
                            let read = |value: ast::Expr| reader.value(&value, node.file_id, start, 0);
                            let is_doc = value_of(&meta, "doc");
                            let deprecated = value_of(&meta, "deprecated").map(read).or_else(|| {
                                let text = note(&meta)?.and_then(|s| {
                                    let text = s.value().map_err(|_| unknown("a wrong string"))?;
                                    Ok((text.into_owned(), place(s.syntax().text_range())))
                                });
                                Some(text)
                            });
                            let for_docs = is_doc.is_some();
                            match is_doc.map(read).or(deprecated) {
                                None => {}
                                Some(Ok((text, place))) if for_docs => {
                                    let doc = beautify(&text, CommentShape::Line);
                                    docs.fragments.push(Fragment { comment: false, inner, doc, indent: 0, place });
                                }
                                Some(Ok((text, place))) => {
                                    docs.notes.push(text);
                                    docs.note_places.push(place);
                                }
                                Some(Err(Unread { why, fatal })) => {
                                    let why = format!("docs not read: {}: {why}", meta.syntax().text());
                                    docs.gaps.push(Gap { file: node.file_id, why, fatal });
                                }
                            }
                        }
                    }
                }
            }
        }
        unindent(&mut docs.fragments);
        for fragment in &docs.fragments {
            fragment.add_to(&mut docs.text);
        }
        docs
    }

    /// All of `parts` as the docs of one item, and the text each part has there: what comes before an item's own docs
    /// changes how far they are indented and where a finding in them is. A part that counts twice is there twice.
    pub(super) fn joined(parts: &[(&Docs, bool)]) -> (Docs, Vec<String>) {
        let mut all = Docs::default();
        let mut ends = Vec::new();
        for (part, twice) in parts {
            for _ in 0..if *twice { 2 } else { 1 } {
                all.fragments.extend(part.fragments.iter().cloned());
            }
            all.note_places.extend(part.note_places.iter().cloned());
            ends.push(all.fragments.len());
        }
        unindent(&mut all.fragments);
        let mut start = 0;
        let mut texts = Vec::new();
        for end in ends {
            let mut text = String::new();
            all.fragments[start..end].iter().for_each(|f| f.add_to(&mut text));
            texts.push(text);
            start = end;
        }
        (all, texts)
    }

    /// Whether there are docs, empty ones included.
    pub(super) fn written(&self) -> bool {
        !self.fragments.is_empty()
    }

    /// Whether none of them is written outside what it is about: their names are the item's own module's then.
    pub(super) fn inner(&self) -> bool {
        self.fragments.iter().all(|f| f.inner)
    }

    /// Whether some are written outside and some inside: of a module rustdoc looks up the names of each in a module of its own.
    pub(super) fn both_sides(&self) -> bool {
        !self.inner() && self.fragments.iter().any(|f| f.inner)
    }

    /// The text of the outer ones and that of the inner ones, of the last `count`: rustc's `DocStrings`.
    pub(super) fn sides(&self, count: usize) -> (String, String) {
        let (mut outer, mut inner) = (String::new(), String::new());
        for fragment in &self.fragments[self.fragments.len().saturating_sub(count)..] {
            fragment.add_to(if fragment.inner { &mut inner } else { &mut outer });
        }
        (outer, inner)
    }

    pub(super) fn count(&self) -> usize {
        self.fragments.len()
    }

    /// Whether all of it was written by another crate's macro: rustc doesn't lint that.
    pub(super) fn foreign(&self) -> bool {
        let places = || self.ends().into_iter().chain(&self.note_places);
        !places().any(|p| p.written) && places().next().is_some_and(|p| p.foreign)
    }

    /// The first and the last doc comment or attribute. rustc takes what is between them for all the docs, which it isn't
    /// when a `use` adds to an item's.
    fn ends(&self) -> Vec<&Place> {
        self.fragments.first().into_iter().chain(self.fragments.last()).map(|f| &f.place).collect()
    }

    /// Where rustdoc reports a link at `range` of `text`, the docs' or a note's: `report_diagnostic`. `whole`: the range
    /// is all of the link, not only its destination.
    pub(super) fn find(&self, db: &RootDatabase, text: &str, range: &Range<usize>, whole: bool) -> Option<(Source, usize)> {
        let Some((source, mut at)) = self.source_of(db, text, range) else { return self.whole() };
        if !whole {
            at += text[range.start..].bytes().take_while(|b| matches!(b, b' ' | b'`')).count();
        }
        Some((source, at))
    }

    /// The start of all the docs and notes: rustdoc's `attr_span`.
    fn whole(&self) -> Option<(Source, usize)> {
        let places = || self.ends().into_iter().chain(&self.note_places);
        let first = places().find(|p| p.written).or_else(|| places().next())?;
        // An included file comes after the one that includes it.
        let in_code = places().find(|p| p.written == first.written && matches!(p.source, Source::File(_))).unwrap_or(first);
        let same = places().filter(|p| p.written == in_code.written && p.source == in_code.source);
        Some((in_code.source.clone(), same.map(|p| p.range.start).min()?))
    }

    /// rustc's `source_span_for_markdown_range`: the start of the range.
    fn source_of(&self, db: &RootDatabase, markdown: &str, range: &Range<usize>) -> Option<(Source, usize)> {
        let text_of = |source: &Source| -> String {
            match source {
                Source::File(file) => db.file_text(*file).text(db).to_string(),
                Source::Included(file) => file.1.clone(),
            }
        };
        let snippet = |p: &Place| text_of(&p.source).get(p.range.clone()).map(str::to_owned);
        if let [one] = self.fragments.as_slice()
            && !one.comment
            && snippet(&one.place)?.trim_end() == markdown.trim_end()
        {
            return Some((one.place.source.clone(), one.place.range.start + range.start));
        }
        if self.fragments.iter().any(|f| !f.comment) {
            let wanted = markdown.get(range.clone()).filter(|w| !w.is_empty())?;
            // Only the fragment that the whole range is in, by the offsets of all of them in one text, has to have it once.
            let mut text = String::new();
            let fragment = self.fragments.iter().find(|fragment| {
                let start = text.len();
                fragment.add_to(&mut text);
                start <= range.start && range.end <= text.len()
            })?;
            let text = snippet(&fragment.place)?;
            let at = text.find(wanted)?;
            // Twice is once too many, also when the two overlap.
            let again = text.as_bytes()[at + 1..].windows(wanted.len()).any(|w| w == wanted.as_bytes());
            return (!again).then(|| (fragment.place.source.clone(), fragment.place.range.start + at));
        }
        let first = &self.fragments.first()?.place;
        if self.fragments.iter().any(|f| f.place.source != first.source || f.place.written != first.written) {
            return None;
        }
        let ends = || self.ends().into_iter().map(|p| p.range.clone());
        let all = ends().map(|r| r.start).min()?..ends().map(|r| r.end).max()?;
        let text = text_of(&first.source).get(all.clone())?.to_owned();
        let within = self.fragments.iter().map(|f| &f.place.range).filter(|r| all.start <= r.start && r.end <= all.end);
        let places: Vec<_> = within.map(|r| r.start - all.start..r.end - all.start).collect();
        Some((first.source.clone(), all.start + in_comments(&text, &places, markdown, range)?))
    }
}

/// Where `range` of `markdown` starts in `source`, the text from the first doc comment of an item to its last;
/// `comments`: where each is in it.
fn in_comments(source: &str, comments: &[Range<usize>], markdown: &str, range: &Range<usize>) -> Option<usize> {
    let code = |text: &str| text.chars().any(|c| !c.is_whitespace());
    let starting = markdown[..range.start].matches('\n').count();
    let mut lines = source.split_terminator('\n');
    // What the source has before the link and the Markdown doesn't: the comment marks and the indentation.
    let (mut extra, mut passed) = (0, 0);
    for (number, wanted) in markdown.split_terminator('\n').enumerate() {
        loop {
            let line = lines.next()?;
            let at = passed..passed + line.len();
            passed = at.end + 1;
            let comment = comments.iter().find(|c| c.start < at.end && at.start < c.end);
            let Some((comment, offset)) = comment.and_then(|c| Some((c, line.find(wanted)?))) else {
                extra += line.len() + 1;
                continue;
            };
            // Code on the comment's line: rustc doesn't try.
            let before = comment.start.checked_sub(at.start).is_some_and(|n| code(&line[..n]));
            let after = comment.end < at.end && code(&line[comment.end - at.start..]);
            if before || after {
                return None;
            }
            if number == starting {
                return Some(range.start + extra + offset);
            }
            extra += line.len() - wanted.len();
            break;
        }
    }
    Some(range.start + extra)
}

impl Fragment {
    /// rustc's `add_doc_fragment`.
    fn add_to(&self, out: &mut String) {
        if self.doc.is_empty() {
            out.push('\n');
        }
        for line in self.doc.lines() {
            let blank = line.chars().all(char::is_whitespace);
            out.push_str(if blank { line } else { line.get(self.indent..).unwrap_or(line) });
            out.push('\n');
        }
    }
}

/// rustc's `unindent_doc_fragments`.
fn unindent(fragments: &mut [Fragment]) {
    let mixed = fragments.windows(2).any(|w| w[0].comment != w[1].comment);
    let add = usize::from(mixed);
    let of = |f: &Fragment| {
        let lines = f.doc.lines().filter(|l| l.chars().any(|c| !c.is_whitespace()));
        lines.map(|l| l.chars().take_while(|c| matches!(c, ' ' | '\t')).count() + if f.comment { 0 } else { add }).min()
    };
    let Some(least) = fragments.iter().filter_map(of).min() else { return };
    for fragment in fragments {
        fragment.indent = if fragment.comment { least } else { least.saturating_sub(add) };
    }
}

/// rustc's `beautify_doc_string`: a comment without the column of stars at its left.
fn beautify(doc: &str, shape: CommentShape) -> String {
    if !doc.contains('\n') {
        return doc.to_owned();
    }
    let mut lines: Vec<&str> = doc.lines().collect();
    let stars = |l: &str| l.chars().all(|c| c == '*');
    let from = usize::from(lines.first().is_some_and(|l| stars(l)));
    let last = lines.len() > from && lines.last().is_some_and(|l| !l.is_empty() && stars(l));
    let to = lines.len() - usize::from(last);
    let mut changed = from != 0 || to != lines.len();
    let lines = &mut lines[from..to];
    if let Some(left) = left_column(lines, shape) {
        changed = true;
        for line in lines.iter_mut() {
            let Some(rest) = line.strip_prefix(&left) else { continue };
            let star = shape == CommentShape::Block && (rest == "*" || rest.starts_with("* ") || rest.starts_with("**"));
            *line = if star { &rest[1..] } else { rest };
        }
    }
    if changed { lines.join("\n") } else { doc.to_owned() }
}

/// What is left of the stars, when every line has one in the same column.
fn left_column(lines: &[&str], shape: CommentShape) -> Option<String> {
    let mut lines = lines;
    if shape == CommentShape::Block {
        if lines.first().is_some_and(|l| !l.trim_start().starts_with('*')) {
            lines = &lines[1..];
        }
        while let Some((_, rest)) = lines.split_first().filter(|(l, _)| l.trim().is_empty()) {
            lines = rest;
        }
        while let Some((_, rest)) = lines.split_last().filter(|(l, _)| l.trim().is_empty()) {
            lines = rest;
        }
    }
    let mut column = usize::MAX;
    for line in lines {
        for (i, c) in line.chars().enumerate() {
            if i > column || !matches!(c, '*' | ' ' | '\t') {
                return None;
            }
            if c == '*' {
                if column == usize::MAX {
                    column = i;
                } else if column != i {
                    return None;
                }
                break;
            }
        }
        if column >= line.len() {
            return None;
        }
    }
    Some(lines.first()?[..column].to_owned())
}

/// Why a value can't be read.
struct Unread {
    why: String,
    fatal: bool,
}

/// rust-analyzer can't tell, rustc may.
fn unknown(why: impl Into<String>) -> Unread {
    Unread { why: why.into(), fatal: false }
}

struct Reader<'a> {
    db: &'a RootDatabase,
    vfs: &'a Vfs,
    module: hir::Module,
    krate: hir::Crate,
}

impl Reader<'_> {
    /// `range` of `file` in the source. `attr`: where the attribute starts, whose macro decides if rustc lints it.
    fn place(&self, file: hir::HirFileId, range: TextRange, attr: TextSize) -> Place {
        let db = self.db;
        let call = match file {
            hir::HirFileId::FileId(file) => {
                return Place { source: Source::File(file.file_id(db)), range: range.into(), written: true, foreign: false };
            }
            hir::HirFileId::MacroFile(call) => call,
        };
        let spans = call.expansion_span_map(db);
        let expansion = spans.span_at(attr).ctx.outer_expn(db);
        let foreign = expansion.is_some_and(|e| MacroCallId::from(e).loc(db).def.krate != self.krate.into());
        let first = resolve_span(db, spans.span_at(range.start()));
        let last = resolve_span(db, spans.span_at(range.end().checked_sub(TextSize::from(1)).unwrap_or_default()));
        let end = if last.file_id == first.file_id { last.range.end().max(first.range.end()) } else { first.range.end() };
        let range = TextRange::new(first.range.start(), end);
        Place { source: Source::File(first.file_id.file_id(db)), range: range.into(), written: false, foreign }
    }

    /// The string `expr` in `file` is, and where rustc says it is.
    fn value(&self, expr: &ast::Expr, file: hir::HirFileId, attr: TextSize, depth: u32) -> Result<(String, Place), Unread> {
        if let ast::Expr::MacroExpr(call) = expr {
            let call = call.macro_call().ok_or_else(|| unknown("not a string"))?;
            return self.expand(&call, file, attr, depth);
        }
        let text = string(expr).ok_or_else(|| Unread { why: "not a string".into(), fatal: true })?;
        Ok((text, self.place(file, expr.syntax().text_range(), attr)))
    }

    fn expand(&self, call: &ast::MacroCall, file: hir::HirFileId, attr: TextSize, depth: u32) -> Result<(String, Place), Unread> {
        let db = self.db;
        let resolver = hir::ModuleId::from(self.module).resolver(db);
        let limit = resolver.top_level_def_map().recursion_limit();
        if depth >= limit {
            return Err(unknown("macros in macros without end"));
        }
        let spans = file.span_map(db);
        let path = call.path().and_then(|p| hir::ModPath::from_src(db, p, &mut |r| spans.span_for_range(r).ctx));
        let path = path.ok_or_else(|| unknown("not a macro's name"))?;
        let range = call.syntax().text_range();
        let mut inside = Vec::new();
        let made = macro_call_as_call_id(
            db,
            AstId::new(file, file.ast_id_map(db).ast_id(call)),
            &path,
            spans.span_for_range(range).ctx,
            ExpandTo::Expr,
            self.krate.into(),
            file.macro_expansion_depth(db) + depth + 1,
            limit,
            |p| resolver.resolve_path_as_macro_def(db, p, Some(MacroSubNs::Bang)),
            &mut |_, call| inside.push(call),
        );
        let made = made.map_err(|_| unknown("unresolved macro"))?;
        if let Some(e) = made.err {
            return Err(unknown(e.render_to_string(db).message));
        }
        let id = made.value.ok_or_else(|| unknown("not expanded"))?;
        inside.into_iter().try_for_each(|c| self.known(c))?;
        let kind = id.loc(db).def.kind;
        let here = self.place(file, range, attr);
        let (text, place) = if matches!(kind, MacroDefKind::BuiltInEager(_, EagerExpander::IncludeStr)) {
            self.include(id)?
        } else {
            self.known(id)?;
            let expanded = id.parse_macro_expansion(db).value.0.syntax_node();
            let expr = expanded.descendants().find_map(ast::Expr::cast).ok_or_else(|| unknown("not a string"))?;
            self.value(&expr, id.into(), TextSize::default(), depth + 1)?
        };
        // What a built-in macro makes is at its call; what another gives, and a file, is where that is.
        let made = matches!(kind, MacroDefKind::BuiltIn(..) | MacroDefKind::BuiltInEager(..)) && matches!(place.source, Source::File(_));
        Ok((text, if made { here } else { Place { written: here.written, foreign: here.foreign, ..place } }))
    }

    /// An error when rust-analyzer's expansion of `call` isn't rustc's.
    fn known(&self, call: MacroCallId) -> Result<(), Unread> {
        let db = self.db;
        if let Some(failed) = call.parse_macro_expansion_error(db) {
            let first = failed.value.first().map(ToString::to_string);
            let why = failed.err.as_ref().map(|e| e.render_to_string(db).message).or(first);
            return Err(unknown(why.unwrap_or_default()));
        }
        match call.loc(db).def.kind {
            MacroDefKind::BuiltIn(
                _,
                BuiltinFnLikeExpander::Line
                | BuiltinFnLikeExpander::Column
                | BuiltinFnLikeExpander::File
                | BuiltinFnLikeExpander::ModulePath,
            ) => Err(unknown("rust-analyzer doesn't know the place of a macro call")),
            // rust-analyzer knows what cargo and the build script set, not nagz's own environment, and makes the rest up.
            MacroDefKind::BuiltInEager(_, EagerExpander::Env)
                if call.parse_macro_expansion(db).value.0.syntax_node().text().to_string().contains("UNRESOLVED_ENV_VAR") =>
            {
                Err(unknown("an environment variable that neither cargo nor the build script sets"))
            }
            // Inside another macro the text is rust-analyzer's, which is empty for a file it didn't load.
            MacroDefKind::BuiltInEager(_, EagerExpander::IncludeStr) => {
                let (path, anchor) = self.included(call)?;
                let file = db.resolve_path(AnchoredPath { anchor, path: &path });
                let loaded = file.is_some_and(|f| self.vfs.line_endings(f).is_some());
                if loaded { Ok(()) } else { Err(unknown(format!("{path}, in another macro, isn't a file rust-analyzer loaded"))) }
            }
            _ => Ok(()),
        }
    }

    /// The path an `include_str!` has, and the file it is relative to.
    fn included(&self, call: MacroCallId) -> Result<(String, FileId), Unread> {
        let db = self.db;
        let kind = &call.loc(db).kind;
        let argument = call.macro_arg_considering_derives(db, kind).0.to_string();
        let parsed = ast::SourceFile::parse(&format!("const PATH: &str = {argument};"), Edition::CURRENT).tree();
        let mut strings = parsed.syntax().descendants_with_tokens().filter_map(|t| ast::String::cast(t.into_token()?));
        let path = strings.next().and_then(|s| s.value().ok().map(std::borrow::Cow::into_owned));
        let path = path.ok_or_else(|| unknown("not a path"))?;
        Ok((path, kind.file_id().original_file_respecting_includes(db).file_id(db)))
    }

    /// The text of the file an `include_str!` names, from the disk: rust-analyzer loads only some of the files in the
    /// packages' directories.
    fn include(&self, call: MacroCallId) -> Result<(String, Place), Unread> {
        let (path, anchor) = self.included(call)?;
        let from = self.vfs.file_path(anchor).as_path().and_then(|p| p.parent()).map(|p| -> PathBuf { p.to_path_buf().into() });
        let path = from.ok_or_else(|| unknown("in a file without a path"))?.join(path);
        let gone = |e: &dyn std::fmt::Display| Unread { why: format!("{}: {e}", path.display()), fatal: true };
        let text = String::from_utf8(std::fs::read(&path).map_err(|e| gone(&e))?).map_err(|e| gone(&e))?;
        let normal = text.strip_prefix('\u{feff}').unwrap_or(&text).replace("\r\n", "\n");
        let path = path.canonicalize().map_err(|e| gone(&e))?;
        let range = 0..normal.len();
        Ok((text, Place { source: Source::Included(Rc::new((path, normal))), range, written: true, foreign: false }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_stars_off_a_block_comment() {
        assert_eq!(beautify(" one\n * two\n *\n ", CommentShape::Block), "one\n two\n\n");
        assert_eq!(beautify("**\n * a\n **", CommentShape::Block), " a\n*");
        assert_eq!(beautify("* a\n* b", CommentShape::Line), "* a\n* b");
        assert_eq!(beautify("one\ntwo", CommentShape::Line), "one\ntwo");
    }

    #[test]
    fn finds_a_link_among_comments() {
        let source = "/// One.\n    ///\n    #[inline]\n    /// Two [`x`].";
        let comments = [0..8, 13..16, 35..source.len()];
        let markdown = "One.\n\nTwo [`x`].\n";
        let range = 11..14;
        assert_eq!(&markdown[range.clone()], "`x`");
        let at = in_comments(source, &comments, markdown, &range).expect("a place");
        assert_eq!(&source[at..at + 3], "`x`");
        // rustc gives up when there is code beside the comment.
        let beside = "/** a */ #[inline]\n/// [`x`]";
        assert_eq!(in_comments(beside, &[0..8, 19..28], "a\n[`x`]\n", &(3..6)), None);
    }
}
