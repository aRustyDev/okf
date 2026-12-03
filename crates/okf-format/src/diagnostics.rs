//! Positioned OKF v0.3 conformance and quality diagnostics.
use crate::{Document, LocatedValue, Span, parse_document, span};
use pulldown_cmark::{Event, HeadingLevel, Parser, Tag};
use serde::Serialize;
use std::collections::BTreeMap;
use time::{Date, OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule_id: String,
    pub severity: Severity,
    pub category: String,
    pub message: String,
    pub path: String,
    pub span: Span,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub errors: usize,
    pub warnings: usize,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug)]
pub struct LintConfig {
    pub required_fields: Vec<String>,
    pub type_fields: BTreeMap<String, Vec<String>>,
}
impl Default for LintConfig {
    fn default() -> Self {
        Self {
            required_fields: vec!["title".into(), "description".into(), "tags".into()],
            type_fields: BTreeMap::new(),
        }
    }
}

struct Reporter<'a> {
    path: &'a str,
    findings: Vec<Finding>,
}
impl Reporter<'_> {
    fn add(
        &mut self,
        rule: &str,
        severity: Severity,
        category: &str,
        message: impl Into<String>,
        location: &Span,
    ) {
        self.findings.push(Finding {
            rule_id: rule.into(),
            severity,
            category: category.into(),
            message: message.into(),
            path: self.path.into(),
            span: location.clone(),
        });
    }
    fn finish(mut self) -> Report {
        self.findings.sort_by(|a, b| {
            (&a.path, a.span.byte_start, &a.rule_id).cmp(&(&b.path, b.span.byte_start, &b.rule_id))
        });
        let errors = self
            .findings
            .iter()
            .filter(|finding| finding.severity == Severity::Error)
            .count();
        let warnings = self.findings.len() - errors;
        Report {
            valid: errors == 0,
            errors,
            warnings,
            findings: self.findings,
        }
    }
}

fn nonempty(node: Option<&LocatedValue>) -> bool {
    node.is_some_and(|n| match &n.value {
        serde_json::Value::Null => false,
        serde_json::Value::String(value) => !value.trim().is_empty(),
        serde_json::Value::Array(values) => !values.is_empty(),
        _ => true,
    })
}
fn is_concept(path: &str, doc: &Document) -> bool {
    let basename = path.rsplit('/').next().unwrap_or(path);
    basename != "index.md"
        && basename != "log.md"
        && doc
            .frontmatter
            .as_ref()
            .and_then(|n| n.get("type"))
            .and_then(|n| n.value.as_str())
            .is_some_and(|s| !s.trim().is_empty())
}
fn date(value: &str) -> bool {
    let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
        .expect("valid date format");
    Date::parse(value, &format).is_ok() || OffsetDateTime::parse(value, &Rfc3339).is_ok()
}
fn date_only(value: &str) -> bool {
    let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
        .expect("valid date format");
    Date::parse(value, &format).is_ok()
}
fn timestamp(reporter: &mut Reporter<'_>, node: Option<&LocatedValue>, field: &str) {
    if let Some(value) = node.filter(|n| nonempty(Some(n)))
        && !value.value.as_str().is_some_and(date)
    {
        reporter.add(
            "okf/metadata/timestamp",
            Severity::Warning,
            "advisory",
            format!("{field} must be a date or an RFC 3339 timestamp with an offset"),
            &value.span,
        );
    }
}
fn list(node: &LocatedValue) -> Vec<&LocatedValue> {
    if node.value.is_array() {
        node.children.iter().map(|(_, child)| child).collect()
    } else {
        vec![node]
    }
}
fn validate_metadata(reporter: &mut Reporter<'_>, fm: &LocatedValue) {
    if let Some(status) = fm.get("status").filter(|n| nonempty(Some(n)))
        && !matches!(
            status.value.as_str(),
            Some("draft" | "stable" | "deprecated")
        )
    {
        reporter.add(
            "okf/lifecycle/status",
            Severity::Warning,
            "advisory",
            "unknown status is not treated as stable",
            &status.span,
        );
    }
    timestamp(reporter, fm.get("stale_after"), "stale_after");
    if let Some(generated) = fm.get("generated").filter(|n| nonempty(Some(n))) {
        if !nonempty(generated.get("by")) {
            reporter.add(
                "okf/trust/generated-by",
                Severity::Warning,
                "advisory",
                "generated requires by",
                &generated.span,
            );
        }
        timestamp(reporter, generated.get("at"), "generated.at");
    }
    for (field, keys) in [
        ("sources", &["resource"][..]),
        ("verified", &["by", "at"][..]),
        ("parameters", &["name", "type"][..]),
    ] {
        if let Some(values) = fm.get(field).filter(|n| nonempty(Some(n))) {
            for entry in list(values) {
                for key in keys {
                    if !nonempty(entry.get(key)) {
                        reporter.add(
                            &format!("okf/metadata/{field}-{key}"),
                            Severity::Warning,
                            "advisory",
                            format!("{field} entry requires {key}"),
                            &entry.span,
                        );
                    }
                }
                if field == "verified" {
                    timestamp(reporter, entry.get("at"), "verified.at");
                }
                if field == "sources" {
                    timestamp(
                        reporter,
                        entry.get("last_modified"),
                        "sources.last_modified",
                    );
                }
            }
        }
    }
    if let Some(window) = fm.get("usage_window") {
        timestamp(reporter, window.get("from"), "usage_window.from");
        timestamp(reporter, window.get("to"), "usage_window.to");
    }
    if fm.get("type").and_then(|n| n.value.as_str()) == Some("Attested Computation")
        && !nonempty(fm.get("runtime"))
    {
        reporter.add(
            "okf/computation/runtime",
            Severity::Warning,
            "advisory",
            "Attested Computation requires runtime to be attestable",
            &fm.span,
        );
    }
}

/// Validate one UTF-8 Markdown document. Broken-link findings require the bundle resolver.
pub fn validate(path: &str, text: &str) -> Report {
    let mut reporter = Reporter {
        path,
        findings: Vec::new(),
    };
    let doc = match parse_document(text) {
        Ok(doc) => doc,
        Err(error) => {
            reporter.add(
                "okf/frontmatter/parse",
                Severity::Error,
                "spec",
                error.message,
                &error.span,
            );
            return reporter.finish();
        }
    };
    let basename = path.rsplit('/').next().unwrap_or(path);
    let root_index = path == "index.md" || path == "./index.md";
    let location = span(text, 0..0);
    if basename == "log.md" && doc.frontmatter.is_some() {
        reporter.add(
            "okf/log/frontmatter",
            Severity::Error,
            "spec",
            "log.md must not have frontmatter",
            &location,
        );
    }
    if basename == "index.md" && !root_index && doc.frontmatter.is_some() {
        reporter.add(
            "okf/index/frontmatter",
            Severity::Error,
            "spec",
            "a nested index.md must not have frontmatter",
            &location,
        );
    }
    if basename == "index.md" {
        let has_heading = Parser::new(&text[doc.body_start..])
            .any(|event| matches!(event, Event::Start(Tag::Heading { .. })));
        if !has_heading {
            reporter.add(
                "okf/index/section",
                Severity::Error,
                "spec",
                "index.md must have a section heading",
                &location,
            );
        }
    }
    if basename == "log.md" {
        for (event, range) in Parser::new(&text[doc.body_start..]).into_offset_iter() {
            if let Event::Start(Tag::Heading {
                level: HeadingLevel::H2,
                ..
            }) = event
            {
                let at = (doc.body_start + range.start)..(doc.body_start + range.end);
                let heading = text[at.clone()].trim().trim_start_matches('#').trim();
                if !date_only(heading) {
                    reporter.add(
                        "okf/log/date",
                        Severity::Error,
                        "spec",
                        "log.md date heading must be YYYY-MM-DD",
                        &span(text, at),
                    );
                }
            }
        }
    }
    if is_concept(path, &doc) {
        validate_metadata(
            &mut reporter,
            doc.frontmatter.as_ref().expect("concept has frontmatter"),
        );
    } else if basename != "index.md" && basename != "log.md" {
        reporter.add(
            "okf/frontmatter/non-concept",
            Severity::Warning,
            "advisory",
            "Markdown file has no non-empty type and is not a concept",
            &location,
        );
    }
    reporter.finish()
}

/// Apply recommended-field checks without modifying the document.
pub fn lint(path: &str, text: &str, config: &LintConfig) -> Report {
    let mut reporter = Reporter {
        path,
        findings: Vec::new(),
    };
    let doc = match parse_document(text) {
        Ok(doc) => doc,
        Err(error) => {
            reporter.add(
                "okf/frontmatter/parse",
                Severity::Error,
                "spec",
                error.message,
                &error.span,
            );
            return reporter.finish();
        }
    };
    if is_concept(path, &doc) {
        let fm = doc.frontmatter.as_ref().expect("concept has frontmatter");
        let concept_type = fm.get("type").and_then(|n| n.value.as_str()).unwrap_or("");
        let mut fields = config.required_fields.clone();
        if let Some(type_fields) = config.type_fields.get(concept_type) {
            fields.extend(type_fields.iter().cloned());
        }
        fields.sort();
        fields.dedup();
        for field in fields {
            if !nonempty(fm.get(&field)) {
                reporter.add(
                    &format!("okf/lint/missing-{field}"),
                    Severity::Warning,
                    "quality",
                    format!("recommended field {field} is missing"),
                    &fm.span,
                );
            }
        }
    }
    reporter.finish()
}
