use okf_format::parse_document;

#[test]
fn poc_occurrences_retain_positions_and_skip_code() {
    let text = "---\nid: 19284015-390b-42b7-8c67-156e62e370aa\nsources:\n  - resource: /source.md\ncomputation: /calc.sql\nexecutor: {resource: /run.md}\nattester:\n  resource: /check.py\n---\n\n[one][ref] [two][ref]\n[multi](\n  /target.md)\n`[inline](bad.md)`\n```md\n[fenced](bad.md)\n```\n\n[ref]: /ref.md\n";
    let document = parse_document(text).unwrap();
    let got: Vec<_> = document
        .occurrences
        .iter()
        .map(|o| {
            (
                o.kind.as_str(),
                o.raw.as_str(),
                o.span.start_line,
                o.span.start_column,
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("source", "/source.md", 4, 15),
            ("computation", "/calc.sql", 5, 14),
            ("executor", "/run.md", 6, 22),
            ("attester", "/check.py", 8, 13),
            ("body", "/ref.md", 11, 1),
            ("body", "/ref.md", 11, 12),
            ("body", "/target.md", 12, 1),
        ]
    );
}

#[test]
fn aliases_duplicate_keys_crlf_and_unicode() {
    let text = "---\r\ntype: Table\r\nname: &name café\r\nalias: *name\r\nsources: [{resource: /é.md}]\r\n---\r\nα [target](foo.md)\r\n";
    let doc = parse_document(text).unwrap();
    let root = doc.frontmatter.unwrap();
    assert_eq!(root.get("alias").unwrap().value, "café");
    let source = doc.occurrences.iter().find(|o| o.kind == "source").unwrap();
    assert_eq!(&text[source.span.byte_start..source.span.byte_end], "/é.md");
    assert_eq!((source.span.start_line, source.span.start_column), (5, 22));
    let link = doc.occurrences.iter().find(|o| o.kind == "body").unwrap();
    assert_eq!((link.span.start_line, link.span.start_column), (7, 3));
    assert_eq!(
        &text[link.span.byte_start..link.span.byte_end],
        "[target](foo.md)"
    );
    let error = parse_document("---\ntype: one\ntype: two\n---\n").unwrap_err();
    assert!(error.message.contains("duplicate YAML key"));
    assert_eq!(error.span.start_line, 3);
}

#[test]
fn invalid_and_untyped_files_are_distinguished() {
    assert!(parse_document("# Readme\n").unwrap().frontmatter.is_none());
    assert!(parse_document("---\ntype: [oops\n---\n").is_err());
    assert!(parse_document("---\ntype: X\n").is_err());
}

#[test]
fn aliases_for_scalar_mapping_and_sequence_report_use_site() {
    let text = "---\ntype: Table\npath: &p /target.md\nsource: &source {resource: /source.md}\nlist: &list [{resource: /list.md}]\ncomputation: *p\nexecutor: *source\nsources: *list\n---\n";
    let doc = parse_document(text).unwrap();
    let rows: Vec<_> = doc
        .occurrences
        .iter()
        .map(|item| {
            (
                item.kind.as_str(),
                item.raw.as_str(),
                item.span.start_line,
                &text[item.span.byte_start..item.span.byte_end],
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("computation", "/target.md", 6, "*p"),
            ("executor", "/source.md", 7, "*source"),
            ("source", "/list.md", 8, "*list")
        ]
    );
}

#[test]
fn yaml_non_string_keys_and_nonfinite_floats_are_retained() {
    let text = "---\ntype: Table\nextra:\n  1: integer key\n  '1': string key\n  [a, b]: sequence key\n  positive: .inf\n  negative: -.inf\n  missing: .nan\n---\n";
    let root = parse_document(text).unwrap().frontmatter.unwrap();
    let extra = root.get("extra").unwrap();
    assert_eq!(extra.entries.len(), 6);
    assert_eq!(extra.entries[0].0.value, 1);
    assert_eq!(extra.get("1").unwrap().value, "string key");
    assert_eq!(extra.entries[2].0.value, serde_json::json!(["a", "b"]));
    assert_eq!(
        extra.get("positive").unwrap().nonfinite.as_deref(),
        Some(".inf")
    );
    assert_eq!(
        extra.get("negative").unwrap().nonfinite.as_deref(),
        Some("-.inf")
    );
    assert_eq!(
        extra.get("missing").unwrap().nonfinite.as_deref(),
        Some(".nan")
    );
    assert!(
        parse_document("---\nextra: {1: a, 1: b}\n---\n")
            .unwrap_err()
            .message
            .contains("duplicate YAML key")
    );
}
