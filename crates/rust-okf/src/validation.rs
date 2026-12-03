//! Bundle validation, quality reports, and SARIF output.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use okf_format::diagnostics::{self, Finding, LintConfig, Severity};
use okf_format::Span;
use serde_json::{json, Value};

struct BundleReport {
    root: PathBuf,
    files: BTreeMap<String, String>,
    findings: Vec<Finding>,
}

fn collect_markdown(root: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries = fs::read_dir(root.join(relative))?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let file_type = entry.file_type()?;
        let path = relative.join(entry.file_name());
        if file_type.is_dir() {
            collect_markdown(root, &path, files)?;
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "md") {
            files.push(path);
        }
    }
    Ok(())
}

fn zero_span() -> Span {
    Span {
        byte_start: 0,
        byte_end: 0,
        start_line: 1,
        start_column: 1,
        end_line: 1,
        end_column: 1,
    }
}

fn build_report(bundle: &Path, lint: bool) -> Result<BundleReport, Box<dyn std::error::Error>> {
    let root = fs::canonicalize(bundle)?;
    if !root.is_dir() {
        return Err(format!("{} is not a directory", root.display()).into());
    }
    let mut paths = Vec::new();
    collect_markdown(&root, Path::new(""), &mut paths)?;
    let mut files = BTreeMap::new();
    let mut findings = Vec::new();
    for path in paths {
        let key = path.to_string_lossy().replace('\\', "/");
        let bytes = fs::read(root.join(&path))?;
        match String::from_utf8(bytes) {
            Ok(text) => {
                let report = if lint {
                    diagnostics::lint(&key, &text, &LintConfig::default())
                } else {
                    diagnostics::validate(&key, &text)
                };
                findings.extend(report.findings);
                files.insert(key, text);
            }
            Err(_) => findings.push(Finding {
                rule_id: "okf/document/invalid-utf8".into(),
                severity: Severity::Error,
                category: "spec".into(),
                message: "Markdown is not UTF-8".into(),
                path: key,
                span: zero_span(),
            }),
        }
    }
    if !lint {
        let graph = okf_engine::graph::Graph::load(&root)?;
        for issue in graph.findings.into_iter().filter(|issue| {
            issue.rule_id == "okf/links/broken" || issue.rule_id == "okf/links/legacy-root"
        }) {
            findings.push(Finding {
                rule_id: issue.rule_id,
                severity: Severity::Warning,
                category: "advisory".into(),
                message: issue.message,
                path: issue.path,
                span: issue.span.unwrap_or_else(zero_span),
            });
        }
    }
    findings.sort_by(|a, b| {
        (&a.path, a.span.byte_start, &a.rule_id).cmp(&(&b.path, b.span.byte_start, &b.rule_id))
    });
    Ok(BundleReport {
        root,
        files,
        findings,
    })
}

/// Check bundle conformance without producing output or writing derived state.
pub(crate) fn bundle_conformant(bundle: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let report = build_report(bundle, false)?;
    Ok(!report
        .findings
        .iter()
        .any(|finding| finding.severity == Severity::Error))
}

fn encoded_path(path: &str) -> String {
    let mut encoded = String::new();
    for byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn uri_prefix(root: &Path) -> PathBuf {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--show-toplevel"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let git_root = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
            root.strip_prefix(git_root)
                .unwrap_or_else(|_| Path::new(""))
                .to_owned()
        }
        _ => PathBuf::new(),
    }
}

fn utf16_position(
    source: Option<&String>,
    byte: usize,
    fallback: (usize, usize),
) -> (usize, usize) {
    let Some(source) = source else {
        return fallback;
    };
    let Some(prefix) = source.get(..byte) else {
        return fallback;
    };
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix
        .rsplit('\n')
        .next()
        .unwrap_or("")
        .encode_utf16()
        .count()
        + 1;
    (line, column)
}

fn sarif(report: &BundleReport) -> Value {
    let prefix = uri_prefix(&report.root);
    let rules: BTreeSet<_> = report
        .findings
        .iter()
        .map(|finding| finding.rule_id.as_str())
        .collect();
    let rules: Vec<_> = rules
        .into_iter()
        .map(|id| json!({"id": id, "shortDescription": {"text": id}}))
        .collect();
    let results: Vec<_> = report.findings.iter().map(|finding| {
        let source = report.files.get(&finding.path);
        let (line, column) = utf16_position(source, finding.span.byte_start, (finding.span.start_line, finding.span.start_column));
        let (end_line, end_column) = utf16_position(source, finding.span.byte_end, (finding.span.end_line, finding.span.end_column));
        let mut region = json!({"startLine": line, "startColumn": column});
        if (end_line, end_column) > (line, column) {
            region["endLine"] = json!(end_line);
            region["endColumn"] = json!(end_column);
        }
        let relative = prefix.join(&finding.path).to_string_lossy().replace('\\', "/");
        json!({
            "ruleId": finding.rule_id,
            "level": if finding.severity == Severity::Error { "error" } else { "warning" },
            "message": {"text": finding.message},
            "locations": [{"physicalLocation": {"artifactLocation": {"uri": encoded_path(&relative), "uriBaseId": "%SRCROOT%"}, "region": region}}],
        })
    }).collect();
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{"tool": {"driver": {"name": "okf", "version": env!("CARGO_PKG_VERSION"), "rules": rules}}, "columnKind": "utf16CodeUnits", "results": results}]
    })
}

fn output(
    report: &BundleReport,
    lint: bool,
    format: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let command = if lint { "lint" } else { "validate" };
    let errors = report
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Error)
        .count();
    let warnings = report.findings.len() - errors;
    match format {
        "sarif" => Ok(serde_json::to_vec_pretty(&sarif(report))?),
        "json" => Ok(serde_json::to_vec_pretty(&json!({
            "schema": format!("okf.{command}.v1"), "command": command,
            "bundles": [report.root], "data": {"valid": errors == 0, "errors": errors, "warnings": warnings}, "findings": report.findings,
        }))?),
        "text" => {
            let mut text = String::new();
            for finding in &report.findings {
                let severity = if finding.severity == Severity::Error {
                    "error"
                } else {
                    "warning"
                };
                text.push_str(&format!(
                    "{}:{}:{}: {} [{}] {}\n",
                    finding.path,
                    finding.span.start_line,
                    finding.span.start_column,
                    severity,
                    finding.rule_id,
                    finding.message
                ));
            }
            text.push_str(&format!("{errors} errors, {warnings} warnings"));
            Ok(text.into_bytes())
        }
        _ => Err(format!("unknown output format {format:?}").into()),
    }
}

fn exit_code(report: &BundleReport, exit_zero: bool) -> ExitCode {
    if !exit_zero
        && report
            .findings
            .iter()
            .any(|finding| finding.severity == Severity::Error)
    {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

pub fn run(bundle: &Path, lint: bool, format: &str, exit_zero: bool) -> ExitCode {
    if !matches!(format, "text" | "json" | "sarif") {
        eprintln!("error: unsupported output format {format:?}");
        return ExitCode::from(4);
    }
    let report = match build_report(bundle, lint) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let rendered = match output(&report, lint, format) {
        Ok(rendered) => rendered,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(3);
        }
    };
    let result = io::stdout()
        .lock()
        .write_all(&rendered)
        .and_then(|()| io::stdout().lock().write_all(b"\n"));
    if let Err(error) = result {
        eprintln!("error: {error}");
        return ExitCode::from(2);
    }
    exit_code(&report, exit_zero)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sarif_reports_invalid_yaml_with_exit_zero() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("bad.md"), "---\ntype: [broken\n---\n").unwrap();
        let report = build_report(dir.path(), false).unwrap();
        assert_eq!(exit_code(&report, false), ExitCode::from(1));
        assert_eq!(exit_code(&report, true), ExitCode::SUCCESS);
        let sarif = sarif(&report);
        assert_eq!(sarif["version"], "2.1.0");
        assert_eq!(
            sarif["runs"][0]["results"][0]["ruleId"],
            "okf/frontmatter/parse"
        );
        assert_eq!(sarif["runs"][0]["results"][0]["level"], "error");
        assert_eq!(
            sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["artifactLocation"]
                ["uri"],
            "bad.md"
        );
    }

    #[test]
    fn sarif_uses_utf16_columns_and_captures_broken_links() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("é.md"),
            "---\ntype: Table\n---\n😀 [bad](missing.md)\n",
        )
        .unwrap();
        let report = build_report(dir.path(), false).unwrap();
        let sarif = sarif(&report);
        let result = &sarif["runs"][0]["results"][0];
        assert_eq!(result["ruleId"], "okf/links/broken");
        assert_eq!(
            result["locations"][0]["physicalLocation"]["region"]["startColumn"],
            4
        );
        assert_eq!(
            result["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "%C3%A9.md"
        );
        assert_eq!(exit_code(&report, false), ExitCode::SUCCESS);
    }
}
