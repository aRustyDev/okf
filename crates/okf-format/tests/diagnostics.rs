use okf_format::diagnostics::{LintConfig, Severity, lint, validate};

#[test]
fn validates_reserved_files_and_plain_markdown() {
    let plain = validate("README.md", "# README\n");
    assert!(plain.valid);
    assert_eq!(plain.findings[0].rule_id, "okf/frontmatter/non-concept");
    assert!(
        validate(
            "index.md",
            "---\nokf_version: '0.3'\ntitle: Docs\n---\n# Index\n"
        )
        .valid
    );
    assert!(!validate("nested/index.md", "---\ntitle: illegal\n---\n# Index\n").valid);
    assert!(!validate("log.md", "---\na: b\n---\n## 2026-12-03\n").valid);
    let report = validate(
        "log.md",
        "# Log\n\n## 2026-02-30\n- error\n\n```md\n## not a date\n```\n",
    );
    assert_eq!(report.errors, 1);
    assert_eq!(report.findings[0].span.start_line, 3);
}

#[test]
fn malformed_frontmatter_is_positioned_and_optional_fields_are_advisory() {
    let bad = validate("x.md", "---\ntype: [bad\n---\n");
    assert!(!bad.valid);
    assert_eq!(bad.findings[0].rule_id, "okf/frontmatter/parse");
    assert_eq!(bad.findings[0].severity, Severity::Error);
    let text = "---\ntype: Attested Computation\nstatus: future\nstale_after: 2026-01-01T12:00:00\nverified: {by: 'human:alice'}\nsources: [{title: missing}]\n---\n";
    let report = validate("calc.md", text);
    assert!(report.valid);
    let rules: Vec<_> = report.findings.iter().map(|f| f.rule_id.as_str()).collect();
    assert!(rules.contains(&"okf/lifecycle/status"));
    assert!(rules.contains(&"okf/metadata/timestamp"));
    assert!(rules.contains(&"okf/metadata/verified-at"));
    assert!(rules.contains(&"okf/metadata/sources-resource"));
    assert!(rules.contains(&"okf/computation/runtime"));
    assert_eq!(
        report
            .findings
            .iter()
            .find(|f| f.rule_id == "okf/metadata/timestamp")
            .unwrap()
            .span
            .start_line,
        4
    );
}

#[test]
fn lint_supports_type_specific_checks_without_requiring_optional_fields() {
    let source = "---\ntype: Table\ntitle: Users\ntags: [auth]\n---\n# Users\n";
    assert!(validate("users.md", source).valid);
    let mut config = LintConfig::default();
    config
        .type_fields
        .insert("Table".into(), vec!["resource".into()]);
    let report = lint("users.md", source, &config);
    assert!(report.valid);
    assert_eq!(
        report
            .findings
            .iter()
            .map(|f| f.rule_id.as_str())
            .collect::<Vec<_>>(),
        vec!["okf/lint/missing-description", "okf/lint/missing-resource"]
    );
    assert!(lint("README.md", "# Readme\n", &config).findings.is_empty());
}
