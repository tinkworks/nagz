//! What a run found and, beside it, what it could not check. An answer never leaves the second out.

use serde_json::{Value, json};

/// Classes of compile error nothing here looks for, whatever the code: each answer names them.
pub const UNSUPPORTED: &[(&str, &str)] = &[
    ("borrow-check", "E0373, E0381, E0382, E0384, E0499, E0502, E0503, E0505, E0506, E0507, E0515, E0594, E0596, E0597, E0716"),
    ("items", "E0038, E0050, E0072, E0119, E0204, E0392, and E0046 for `drop`"),
    ("derives", "E0277 and E0369 inside what a derive or another macro writes"),
    ("lifetimes", "E0106, E0261, E0310, E0521, E0621 and 'lifetime may not live long enough'"),
    ("lints", "a denied lint (unused_imports, dead_code, unused_must_use)"),
    ("const-eval", "E0080 and errors found when a generic is instantiated"),
    ("link", "link errors"),
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub place: Place,
    /// rustc's code, or a name where rustc has none (`syntax`, `macro`).
    pub code: String,
    /// `ra`: rust-analyzer's own diagnostic. `own`: a check of this spike (`paths.rs`, `more.rs`).
    pub source: &'static str,
    pub message: String,
    pub krate: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NotChecked {
    pub kind: &'static str,
    pub place: Option<Place>,
    pub krate: Option<String>,
    pub reason: String,
}

impl NotChecked {
    pub fn whole(kind: &'static str, reason: String) -> NotChecked {
        NotChecked { kind, place: None, krate: None, reason }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub crates: usize,
    pub modules: usize,
    pub bodies: usize,
    pub bodies_not_checked: usize,
    pub expressions: usize,
    pub expressions_unknown: usize,
    /// Places switched off by `cfg` for this target and these features: another target has to check them.
    pub inactive: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub not_checked: Vec<NotChecked>,
    pub counts: Counts,
}

impl Report {
    /// 1: errors. 3: none found, but something was not checked: a run has always left out half of `cfg(test)`, so
    /// this is what a good tree gets. 4: no crate was checked at all. 0 would need `not_checked` to be empty.
    pub fn exit_code(&self) -> u8 {
        if !self.findings.is_empty() {
            1
        } else if self.counts.crates == 0 {
            4
        } else if !self.not_checked.is_empty() {
            3
        } else {
            0
        }
    }

    pub fn sort(&mut self) {
        self.findings.sort();
        self.findings.dedup_by(|a, b| a.place == b.place && a.code == b.code);
        self.not_checked.sort();
        self.not_checked.dedup();
    }

    pub fn verdict(&self) -> String {
        let found = match self.findings.len() {
            _ if self.counts.crates == 0 => "nothing was checked".to_owned(),
            0 => "found nothing in what was checked".to_owned(),
            n => format!("{n} errors"),
        };
        let classes: Vec<&str> = UNSUPPORTED.iter().map(|(kind, _)| *kind).collect();
        format!(
            "{found}; not checked: {} places, {} of {} bodies, and never: {}",
            self.not_checked.len(),
            self.counts.bodies_not_checked,
            self.counts.bodies,
            classes.join(", ")
        )
    }

    pub fn json(&self) -> Value {
        let place = |p: &Place| json!({"file": p.file, "line": p.line, "column": p.column, "end_line": p.end_line});
        let findings: Vec<Value> = self
            .findings
            .iter()
            .map(|f| {
                json!({"place": place(&f.place), "code": f.code, "source": f.source, "message": f.message,
                       "crate": f.krate})
            })
            .collect();
        let not_checked: Vec<Value> = self
            .not_checked
            .iter()
            .map(|n| json!({"kind": n.kind, "place": n.place.as_ref().map(place), "crate": n.krate, "reason": n.reason}))
            .collect();
        let c = &self.counts;
        json!({
            "verdict": self.verdict(),
            "findings": findings,
            "not_checked": not_checked,
            "never_checked": UNSUPPORTED.iter().map(|(k, v)| json!({"kind": k, "what": v})).collect::<Vec<_>>(),
            "counts": {
                "crates": c.crates, "modules": c.modules, "bodies": c.bodies,
                "bodies_not_checked": c.bodies_not_checked, "expressions": c.expressions,
                "expressions_unknown": c.expressions_unknown, "inactive": c.inactive,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(line: u32) -> Finding {
        let place = Place { file: "a.rs".to_owned(), line, column: 1, end_line: line };
        Finding { place, code: "E0308".to_owned(), source: "ra", message: String::new(), krate: "a".to_owned() }
    }

    #[test]
    fn nothing_checked_is_not_success() {
        let report = Report::default();
        assert_eq!(report.exit_code(), 4);
        assert!(report.verdict().starts_with("nothing was checked"));
    }

    #[test]
    fn a_place_that_was_not_checked_is_not_success() {
        let mut report = Report { counts: Counts { crates: 1, ..Counts::default() }, ..Report::default() };
        assert_eq!(report.exit_code(), 0);
        assert!(report.verdict().contains("borrow-check"), "{}", report.verdict());
        report.not_checked.push(NotChecked::whole("proc-macro", "did not load".to_owned()));
        assert_eq!(report.exit_code(), 3);
        report.findings.push(finding(1));
        assert_eq!(report.exit_code(), 1);
    }

    #[test]
    fn one_error_seen_from_two_crates_is_one() {
        let mut report = Report { findings: vec![finding(2), finding(1), finding(2)], ..Report::default() };
        report.findings[0].krate = "b".to_owned();
        report.sort();
        assert_eq!(report.findings.iter().map(|f| f.place.line).collect::<Vec<_>>(), [1, 2]);
    }
}
