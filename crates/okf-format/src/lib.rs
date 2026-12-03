//! OKF document parsing with original source locations.
use pulldown_cmark::{Event as MarkdownEvent, Options, Parser as MarkdownParser, Tag};
use saphyr::Scalar;
use saphyr_parser::{Event, Parser, SpannedEventReceiver};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub byte_start: usize,
    pub byte_end: usize,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocatedValue {
    pub value: Value,
    pub span: Span,
    /// Sequence items in order. Mapping entries are retained separately.
    pub children: Vec<(String, LocatedValue)>,
    /// Full YAML mapping entries, including keys that cannot be represented in JSON.
    pub entries: Vec<(LocatedValue, LocatedValue)>,
    /// Non-finite float spelling, since JSON has no corresponding number.
    pub nonfinite: Option<String>,
}
impl LocatedValue {
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.entries
            .iter()
            .find(|(name, _)| name.nonfinite.is_none() && name.value.as_str() == Some(key))
            .map(|(_, value)| value)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Occurrence {
    pub kind: String,
    pub raw: String,
    pub span: Span,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub frontmatter: Option<LocatedValue>,
    pub body_start: usize,
    pub occurrences: Vec<Occurrence>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} at {}:{}",
            self.message, self.span.start_line, self.span.start_column
        )
    }
}
impl std::error::Error for ParseError {}
fn span(text: &str, range: Range<usize>) -> Span {
    fn position(text: &str, byte: usize) -> (usize, usize) {
        let prefix = &text[..byte];
        (
            prefix.bytes().filter(|b| *b == b'\n').count() + 1,
            prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
        )
    }
    let (start_line, start_column) = position(text, range.start);
    let (end_line, end_column) = position(text, range.end);
    Span {
        byte_start: range.start,
        byte_end: range.end,
        start_line,
        start_column,
        end_line,
        end_column,
    }
}
struct Events<'a>(Vec<(Event<'a>, saphyr_parser::Span)>);
impl<'a> SpannedEventReceiver<'a> for Events<'a> {
    fn on_event(&mut self, event: Event<'a>, span: saphyr_parser::Span) {
        self.0.push((event, span));
    }
}
struct YamlReader<'a> {
    text: &'a str,
    base: usize,
    char_offsets: Vec<usize>,
    events: Vec<(Event<'a>, saphyr_parser::Span)>,
    cursor: usize,
    anchors: HashMap<usize, LocatedValue>,
    alias_budget: usize,
}
impl YamlReader<'_> {
    fn location(&self, marker: saphyr_parser::Span) -> Span {
        let start =
            self.base + self.char_offsets[marker.start.index().min(self.char_offsets.len() - 1)];
        let end =
            self.base + self.char_offsets[marker.end.index().min(self.char_offsets.len() - 1)];
        span(self.text, start..end.max(start))
    }
    fn error(&self, marker: saphyr_parser::Span, message: &str) -> ParseError {
        ParseError {
            message: message.to_owned(),
            span: self.location(marker),
        }
    }
    fn node(&mut self) -> Result<LocatedValue, ParseError> {
        let (event, marker) = self.events[self.cursor].clone();
        self.cursor += 1;
        let location = self.location(marker);
        let (value, children, entries, nonfinite, anchor) = match event {
            Event::Scalar(raw, style, anchor, tag) => {
                let scalar = Scalar::parse_from_cow_and_metadata(raw, style, tag.as_ref())
                    .ok_or_else(|| self.error(marker, "invalid YAML scalar"))?;
                let nonfinite = match &scalar {
                    Scalar::FloatingPoint(v) if v.0.is_nan() => Some(".nan".to_owned()),
                    Scalar::FloatingPoint(v) if v.0 == f64::INFINITY => Some(".inf".to_owned()),
                    Scalar::FloatingPoint(v) if v.0 == f64::NEG_INFINITY => {
                        Some("-.inf".to_owned())
                    }
                    _ => None,
                };
                let value = match scalar {
                    Scalar::Null => Value::Null,
                    Scalar::Boolean(v) => Value::Bool(v),
                    Scalar::Integer(v) => Value::from(v),
                    Scalar::FloatingPoint(v) => serde_json::Number::from_f64(v.0)
                        .map(Value::Number)
                        .unwrap_or_else(|| {
                            Value::String(nonfinite.clone().expect("non-finite float"))
                        }),
                    Scalar::String(v) => Value::String(v.into_owned()),
                };
                (value, Vec::new(), Vec::new(), nonfinite, anchor)
            }
            Event::Alias(anchor) => {
                let node = self
                    .anchors
                    .get(&anchor)
                    .ok_or_else(|| self.error(marker, "unknown or recursive YAML alias"))?;
                fn count(node: &LocatedValue) -> usize {
                    1 + node
                        .children
                        .iter()
                        .map(|(_, child)| count(child))
                        .sum::<usize>()
                        + node
                            .entries
                            .iter()
                            .map(|(key, value)| count(key) + count(value))
                            .sum::<usize>()
                }
                let size = count(node);
                if size > self.alias_budget {
                    return Err(self.error(marker, "YAML alias expansion limit exceeded"));
                }
                self.alias_budget -= size;
                let mut node = node.clone();
                fn relocate(node: &mut LocatedValue, location: &Span) {
                    node.span = location.clone();
                    for (_, child) in &mut node.children {
                        relocate(child, location);
                    }
                    for (key, value) in &mut node.entries {
                        relocate(key, location);
                        relocate(value, location);
                    }
                }
                relocate(&mut node, &location);
                return Ok(node);
            }
            Event::SequenceStart(anchor, _) => {
                let mut children = Vec::new();
                let mut values = Vec::new();
                while !matches!(self.events[self.cursor].0, Event::SequenceEnd) {
                    let node = self.node()?;
                    values.push(node.value.clone());
                    children.push(((values.len() - 1).to_string(), node));
                }
                self.cursor += 1;
                (Value::Array(values), children, Vec::new(), None, anchor)
            }
            Event::MappingStart(anchor, _) => {
                let mut entries: Vec<(LocatedValue, LocatedValue)> = Vec::new();
                let mut values = Map::new();
                while !matches!(self.events[self.cursor].0, Event::MappingEnd) {
                    let key = self.node()?;
                    // Compare semantic YAML keys, ignoring source positions.
                    fn same_key(a: &LocatedValue, b: &LocatedValue) -> bool {
                        a.value == b.value
                            && a.nonfinite == b.nonfinite
                            && a.entries.len() == b.entries.len()
                            && a.entries
                                .iter()
                                .zip(&b.entries)
                                .all(|((ak, av), (bk, bv))| same_key(ak, bk) && same_key(av, bv))
                            && a.children.len() == b.children.len()
                            && a.children
                                .iter()
                                .zip(&b.children)
                                .all(|((_, av), (_, bv))| same_key(av, bv))
                    }
                    if entries.iter().any(|(existing, _)| same_key(existing, &key)) {
                        return Err(ParseError {
                            message: "duplicate YAML key".into(),
                            span: key.span,
                        });
                    }
                    let node = self.node()?;
                    if key.nonfinite.is_none()
                        && let Some(name) = key.value.as_str()
                    {
                        values.insert(name.to_owned(), node.value.clone());
                    }
                    entries.push((key, node));
                }
                self.cursor += 1;
                (Value::Object(values), Vec::new(), entries, None, anchor)
            }
            _ => return Err(self.error(marker, "expected YAML value")),
        };
        let node = LocatedValue {
            value,
            span: location,
            children,
            entries,
            nonfinite,
        };
        if anchor != 0 {
            self.anchors.insert(anchor, node.clone());
        }
        Ok(node)
    }
}
/// Parse frontmatter and reference occurrences, retaining source byte positions.
pub fn parse_document(text: &str) -> Result<Document, ParseError> {
    let mut body_start = 0;
    let mut frontmatter = None;
    if text.lines().next().is_some_and(|line| line == "---") {
        let opening_end = text.find('\n').map_or(text.len(), |i| i + 1);
        let mut cursor = opening_end;
        let mut closing = None;
        for line in text[opening_end..].split_inclusive('\n') {
            let contents = line.trim_end_matches(['\r', '\n']);
            if contents == "---" {
                closing = Some((cursor, cursor + line.len()));
                break;
            }
            cursor += line.len();
        }
        let (yaml_end, after) = closing.ok_or_else(|| ParseError {
            message: "unclosed YAML frontmatter".into(),
            span: span(text, 0..opening_end),
        })?;
        body_start = after;
        let yaml = &text[opening_end..yaml_end];
        let mut receiver = Events(Vec::new());
        Parser::new_from_str(yaml)
            .load(&mut receiver, false)
            .map_err(|error| ParseError {
                message: error.to_string(),
                span: {
                    let byte = yaml
                        .char_indices()
                        .map(|(i, _)| i)
                        .chain(std::iter::once(yaml.len()))
                        .nth(error.marker().index())
                        .unwrap_or(yaml.len());
                    span(text, (opening_end + byte)..(opening_end + byte))
                },
            })?;
        let offsets = yaml
            .char_indices()
            .map(|(offset, _)| offset)
            .chain(std::iter::once(yaml.len()))
            .collect();
        let mut reader = YamlReader {
            text,
            base: opening_end,
            char_offsets: offsets,
            events: receiver.0,
            cursor: 0,
            anchors: HashMap::new(),
            alias_budget: 100_000,
        };
        while reader.cursor < reader.events.len()
            && matches!(
                reader.events[reader.cursor].0,
                Event::StreamStart | Event::DocumentStart(_)
            )
        {
            reader.cursor += 1;
        }
        let node = reader.node()?;
        if !node.value.is_object() {
            return Err(ParseError {
                message: "frontmatter must be a YAML mapping".into(),
                span: node.span,
            });
        }
        frontmatter = Some(node);
    }
    let mut occurrences = Vec::new();
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES);
    for (event, range) in MarkdownParser::new_ext(&text[body_start..], options).into_offset_iter() {
        if let MarkdownEvent::Start(Tag::Link { dest_url, .. }) = event {
            occurrences.push(Occurrence {
                kind: "body".into(),
                raw: dest_url.to_string(),
                span: span(text, (body_start + range.start)..(body_start + range.end)),
            });
        }
    }
    if let Some(root) = &frontmatter {
        let mut add = |kind: &str, node: Option<&LocatedValue>| {
            if let Some(node) = node
                && let Some(raw) = node.value.as_str().filter(|s| !s.is_empty())
            {
                occurrences.push(Occurrence {
                    kind: kind.into(),
                    raw: raw.into(),
                    span: node.span.clone(),
                });
            }
        };
        for field in ["resource", "computation", "superseded_by"] {
            add(field, root.get(field));
        }
        for field in ["executor", "attester"] {
            add(field, root.get(field).and_then(|n| n.get("resource")));
        }
        if let Some(sources) = root.get("sources") {
            if sources.value.is_array() {
                for (_, source) in &sources.children {
                    add("source", source.get("resource"));
                }
            } else {
                add("source", sources.get("resource"));
            }
        }
    }
    occurrences.sort_by_key(|item| (item.span.byte_start, item.span.byte_end));
    Ok(Document {
        frontmatter,
        body_start,
        occurrences,
    })
}

pub mod diagnostics;
