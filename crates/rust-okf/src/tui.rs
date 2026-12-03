//! Terminal explorer over the same graph used by the command-line interface.
use std::io::{self, IsTerminal, Stdout};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config_write::{self, Scope};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use okf_engine::{config, graph::Graph};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Modifier, Style},
    text::{Line, Text},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
    Terminal,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Read,
    Backlinks,
    Findings,
}

struct App {
    graph: Graph,
    filter: String,
    filtering: bool,
    selected: usize,
    scroll: u16,
    view: View,
    status: String,
    config: Option<ConfigEditor>,
}

impl App {
    fn new(graph: Graph) -> Self {
        Self {
            graph,
            filter: String::new(),
            filtering: false,
            selected: 0,
            scroll: 0,
            view: View::Read,
            status: String::new(),
            config: None,
        }
    }

    fn visible(&self) -> Vec<usize> {
        let needle = self.filter.to_lowercase();
        self.graph
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| {
                node.kind == "concept"
                    && (needle.is_empty()
                        || node.path.to_lowercase().contains(&needle)
                        || node
                            .title
                            .as_deref()
                            .unwrap_or("")
                            .to_lowercase()
                            .contains(&needle)
                        || node
                            .concept_type
                            .as_deref()
                            .unwrap_or("")
                            .to_lowercase()
                            .contains(&needle))
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn selected_path(&self) -> Option<&str> {
        let index = *self.visible().get(self.selected)?;
        Some(&self.graph.nodes[index].path)
    }

    fn detail(&self) -> String {
        if self.view == View::Findings {
            if self.graph.findings.is_empty() {
                return "No findings".into();
            }
            return self
                .graph
                .findings
                .iter()
                .map(|finding| {
                    let line = finding
                        .span
                        .as_ref()
                        .map(|span| format!(":{}:{}", span.start_line, span.start_column))
                        .unwrap_or_default();
                    format!(
                        "{}{}  {}  {}\n{}",
                        finding.path, line, finding.severity, finding.rule_id, finding.message
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        let Some(path) = self.selected_path() else {
            return "No concepts match the filter".into();
        };
        if self.view == View::Backlinks {
            let backlinks = self.graph.backlinks(path);
            if backlinks.is_empty() {
                return "No incoming references".into();
            }
            return backlinks
                .into_iter()
                .map(|reference| {
                    format!(
                        "{}:{}:{}  {}\n{}",
                        reference.source,
                        reference.span.start_line,
                        reference.span.start_column,
                        reference.kind,
                        reference.raw
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        match std::fs::read_to_string(self.graph.root.join(path)) {
            Ok(content) => content,
            Err(error) => format!("Unable to read {path}: {error}"),
        }
    }

    fn handle(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if let Some(editor) = &mut self.config {
            if editor.handle(key) {
                self.config = None;
            }
            return false;
        }
        if self.filtering {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                    self.selected = 0;
                    self.scroll = 0;
                }
                KeyCode::Char(character)
                    if !key.modifiers.contains(event::KeyModifiers::CONTROL) =>
                {
                    self.filter.push(character);
                    self.selected = 0;
                    self.scroll = 0;
                }
                _ => {}
            }
            return false;
        }
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(self.visible().len().saturating_sub(1));
                self.scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                self.scroll = 0;
            }
            KeyCode::Enter | KeyCode::Char('d') => {
                self.view = View::Read;
                self.scroll = 0;
            }
            KeyCode::Char('b') => {
                self.view = View::Backlinks;
                self.scroll = 0;
            }
            KeyCode::Char('g') => {
                self.view = View::Findings;
                self.scroll = 0;
            }
            KeyCode::Char('c') => match ConfigEditor::from_environment() {
                Ok(editor) => self.config = Some(editor),
                Err(error) => self.status = format!("Configuration failed: {error}"),
            },
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Esc => {
                self.filter.clear();
                self.selected = 0;
                self.view = View::Read;
                self.scroll = 0;
            }
            KeyCode::Char('r') => match Graph::load(&self.graph.root) {
                Ok(graph) => {
                    self.graph = graph;
                    self.selected = 0;
                    self.scroll = 0;
                    self.status = "Refreshed".into();
                }
                Err(error) => self.status = format!("Refresh failed: {error}"),
            },
            _ => {}
        }
        false
    }
}

fn draw(frame: &mut ratatui::Frame<'_>, app: &App) {
    if let Some(editor) = &app.config {
        draw_config(frame, editor);
        return;
    }
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(5),
            Constraint::Length(2),
        ])
        .split(frame.area());
    let header = if app.filtering {
        format!("Filter: {}_", app.filter)
    } else {
        format!("{}   Filter: {}", app.graph.root.display(), app.filter)
    };
    frame.render_widget(
        Paragraph::new(header).block(Block::default().borders(Borders::BOTTOM)),
        outer[0],
    );
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(32), Constraint::Percentage(68)])
        .split(outer[1]);
    let visible = app.visible();
    let items = visible
        .iter()
        .map(|index| {
            let node = &app.graph.nodes[*index];
            let title = node
                .title
                .as_deref()
                .unwrap_or(node.concept_id.as_deref().unwrap_or(&node.path));
            let kind = node.concept_type.as_deref().unwrap_or("");
            ListItem::new(Line::from(format!("{title}  [{kind}]")))
        })
        .collect::<Vec<_>>();
    let mut selection = ListState::default();
    if !visible.is_empty() {
        selection.select(Some(app.selected.min(visible.len() - 1)));
    }
    frame.render_stateful_widget(
        List::new(items)
            .block(Block::default().title("Concepts").borders(Borders::ALL))
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
        panes[0],
        &mut selection,
    );
    let title = match app.view {
        View::Read => app.selected_path().unwrap_or("Read"),
        View::Backlinks => "Incoming references",
        View::Findings => "Findings",
    };
    frame.render_widget(
        Paragraph::new(Text::raw(app.detail()))
            .block(Block::default().title(title).borders(Borders::ALL))
            .scroll((app.scroll, 0))
            .wrap(Wrap { trim: false }),
        panes[1],
    );
    let footer = if app.status.is_empty() {
        "↑↓/j k select  Enter read  / filter  b backlinks  g findings  c config  PgUp/PgDn scroll  r refresh  q quit"
    } else {
        &app.status
    };
    frame.render_widget(Paragraph::new(footer), outer[2]);
}

struct ConfigEditor {
    start: PathBuf,
    home: PathBuf,
    effective: config::EffectiveConfig,
    draft: String,
    scope: Scope,
    project_before: Option<Vec<u8>>,
    user_before: Option<Vec<u8>>,
    status: String,
    scroll: u16,
}

fn config_snapshot(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl ConfigEditor {
    fn from_environment() -> io::Result<Self> {
        let start = std::env::current_dir()?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        Self::new(&start, &home)
    }

    fn new(start: &Path, home: &Path) -> io::Result<Self> {
        let start = std::fs::canonicalize(start)?;
        let home = std::fs::canonicalize(home)?;
        let effective = config::load(&start, &home, None).map_err(io::Error::other)?;
        let project_before = effective
            .workspace
            .as_ref()
            .map(|root| config_snapshot(&root.join(".okf.toml")))
            .transpose()?
            .flatten();
        let user_before = config_snapshot(&home.join(".config/okf.toml"))?;
        let draft = effective.settings.context.clone().unwrap_or_default();
        let scope = if effective.workspace.is_some() {
            Scope::Project
        } else {
            Scope::User
        };
        Ok(Self {
            start,
            home,
            effective,
            draft,
            scope,
            project_before,
            user_before,
            status: String::new(),
            scroll: 0,
        })
    }

    fn target(&self) -> PathBuf {
        match self.scope {
            Scope::Project => self
                .effective
                .workspace
                .as_ref()
                .expect("project scope requires a workspace")
                .join(".okf.toml"),
            Scope::User | Scope::Auto => self.home.join(".config/okf.toml"),
        }
    }

    fn save(&mut self) {
        let expected = match self.scope {
            Scope::Project => &self.project_before,
            _ => &self.user_before,
        };
        let path = self.target();
        match config_write::set_context_if_unchanged(
            &self.start,
            &self.home,
            &self.draft,
            self.scope,
            &path,
            expected.clone(),
        ) {
            Ok(result) => match Self::new(&self.start, &self.home) {
                Ok(mut updated) => {
                    updated.scope = self.scope;
                    updated.status = if result["shadowed"] == true {
                        format!(
                            "Saved {} (shadowed by {})",
                            path.display(),
                            result["origin"].as_str().unwrap_or("another layer")
                        )
                    } else {
                        format!("Saved {}", path.display())
                    };
                    *self = updated;
                }
                Err(error) => {
                    self.status = format!("Saved, but could not reload configuration: {error}")
                }
            },
            Err(error) => self.status = format!("Not saved: {error}"),
        }
    }

    fn handle(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        let control = key.modifiers.contains(event::KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => return true,
            KeyCode::Char('s') if control => self.save(),
            KeyCode::Char('u') if control => {
                self.draft.clear();
                self.status.clear();
            }
            KeyCode::Tab if self.effective.workspace.is_some() => {
                self.scope = if self.scope == Scope::Project {
                    Scope::User
                } else {
                    Scope::Project
                };
                self.status.clear();
            }
            KeyCode::Backspace => {
                self.draft.pop();
                self.status.clear();
            }
            KeyCode::Char(ch) if !control && !key.modifiers.contains(event::KeyModifiers::ALT) => {
                self.draft.push(ch);
                self.status.clear();
            }
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            _ => {}
        }
        false
    }

    fn provenance(&self) -> String {
        fn flatten(
            prefix: &str,
            value: &serde_json::Value,
            lines: &mut Vec<(String, serde_json::Value)>,
        ) {
            if let serde_json::Value::Object(map) = value {
                if map.is_empty() && !prefix.is_empty() {
                    lines.push((prefix.to_owned(), value.clone()));
                }
                for (key, value) in map {
                    let name = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    flatten(&name, value, lines);
                }
            } else {
                lines.push((prefix.to_owned(), value.clone()));
            }
        }
        let mut values = Vec::new();
        flatten(
            "",
            &serde_json::to_value(&self.effective.settings).expect("serializable settings"),
            &mut values,
        );
        values
            .into_iter()
            .map(|(key, value)| {
                let origins = self.effective.origins.get(&key);
                let winner = origins
                    .and_then(|items| items.last())
                    .map(|origin| origin.source.as_str())
                    .unwrap_or("default");
                let mut text = format!("{key} = {value}\n  from {winner}");
                if let Some(items) = origins {
                    for origin in items.iter().rev().skip(1) {
                        text.push_str(&format!(
                            "\n  shadowed: {} = {}",
                            origin.source, origin.value
                        ));
                    }
                }
                text
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

fn draw_config(frame: &mut ratatui::Frame<'_>, editor: &ConfigEditor) {
    let areas = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Min(4),
            Constraint::Length(3),
        ])
        .split(frame.area());
    let scope = if editor.scope == Scope::Project {
        "project"
    } else {
        "user"
    };
    let draft = format!(
        "Context: {}_\nScope: {scope}  →  {}",
        editor.draft,
        editor.target().display()
    );
    frame.render_widget(
        Paragraph::new(draft).block(
            Block::default()
                .title("Edit configuration")
                .borders(Borders::ALL),
        ),
        areas[0],
    );
    frame.render_widget(
        Paragraph::new(editor.provenance())
            .block(
                Block::default()
                    .title("Effective values and origins")
                    .borders(Borders::ALL),
            )
            .scroll((editor.scroll, 0))
            .wrap(Wrap { trim: false }),
        areas[1],
    );
    let footer = format!(
        "Tab scope  Ctrl+U clear  Ctrl+S save  Esc cancel/close  PgUp/PgDn scroll\n{}",
        editor.status
    );
    frame.render_widget(Paragraph::new(footer), areas[2]);
}

/// Edit effective configuration without requiring a selected bundle.
pub fn run_config(start: &Path, home: &Path) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "configuration editor requires an interactive terminal",
        ));
    }
    let mut editor = ConfigEditor::new(start, home)?;
    enable_raw_mode()?;
    let _guard = TerminalGuard;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal: Terminal<CrosstermBackend<Stdout>> =
        Terminal::new(CrosstermBackend::new(io::stdout()))?;
    loop {
        terminal.draw(|frame| draw_config(frame, &editor))?;
        if event::poll(Duration::from_millis(250))? {
            if let Event::Key(key) = event::read()? {
                if editor.handle(key) {
                    break;
                }
            }
        }
    }
    Ok(())
}

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

/// Browse a standalone bundle in the terminal. Refresh reloads the source files.
pub fn run(graph: &Graph) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "TUI requires an interactive terminal",
        ));
    }
    if !graph.root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "TUI requires a local bundle",
        ));
    }
    enable_raw_mode()?;
    let _guard = TerminalGuard;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal: Terminal<CrosstermBackend<Stdout>> = Terminal::new(backend)?;
    let mut app = App::new(graph.clone());
    loop {
        terminal.draw(|frame| draw(frame, &app))?;
        if event::poll(Duration::from_millis(250))? {
            if let Event::Key(key) = event::read()? {
                if app.handle(key) {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::backend::TestBackend;

    #[test]
    fn filter_selection_read_and_backlinks() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("one.md"),
            "---\ntype: Table\ntitle: One\n---\n\n[Two](two.md)\n",
        )
        .unwrap();
        std::fs::write(
            temp.path().join("two.md"),
            "---\ntype: Table\ntitle: Two\n---\n",
        )
        .unwrap();
        let graph = Graph::load(temp.path()).unwrap();
        let mut app = App::new(graph);
        app.handle(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        app.handle(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        app.handle(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        app.handle(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
        app.handle(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.selected_path(), Some("two.md"));
        assert!(app.detail().contains("title: Two"));
        app.handle(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(app.detail().contains("one.md:6:1"));
        let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
    }

    #[test]
    fn config_editor_validates_saves_and_preserves_external_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let home = temp.path().join("home");
        std::fs::create_dir_all(root.join("bundle")).unwrap();
        std::fs::create_dir_all(home.join(".config")).unwrap();
        std::fs::write(home.join(".config/okf.toml"), "context = 'old'\n").unwrap();
        std::fs::write(root.join(".okf.toml"), "context = 'bundle'\n").unwrap();
        let mut editor = ConfigEditor::new(&root, &home).unwrap();
        let provenance = editor.provenance();
        assert!(provenance.contains("shadowed:"));
        assert!(provenance.contains(home.join(".config/okf.toml").to_str().unwrap()));
        assert!(provenance.contains(root.join(".okf.toml").to_str().unwrap()));
        let original = std::fs::read(root.join(".okf.toml")).unwrap();
        editor.draft = "missing".into();
        editor.save();
        assert!(editor.status.starts_with("Not saved:"));
        assert_eq!(std::fs::read(root.join(".okf.toml")).unwrap(), original);
        editor.draft = "bundle".into();
        std::fs::write(
            root.join(".okf.toml"),
            "context = 'bundle'\n# external edit\n",
        )
        .unwrap();
        editor.save();
        assert!(editor.status.contains("changed"));
        assert!(std::fs::read_to_string(root.join(".okf.toml"))
            .unwrap()
            .contains("external edit"));
        assert_eq!(editor.draft, "bundle");
        let mut editor = ConfigEditor::new(&root, &home).unwrap();
        editor.draft = root.join("bundle").to_string_lossy().into_owned();
        editor.save();
        assert!(editor.status.starts_with("Saved"));
        assert!(std::fs::read_to_string(root.join(".okf.toml"))
            .unwrap()
            .contains("external edit"));
        let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
        terminal.draw(|frame| draw_config(frame, &editor)).unwrap();
        editor.draft = "unsaved".into();
        assert!(editor.handle(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(!std::fs::read_to_string(root.join(".okf.toml"))
            .unwrap()
            .contains("unsaved"));
    }

    #[test]
    fn config_editor_can_save_a_shadowed_user_context() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let home = temp.path().join("home");
        std::fs::create_dir_all(root.join("project_bundle")).unwrap();
        std::fs::create_dir_all(home.join("user_bundle")).unwrap();
        std::fs::write(root.join(".okf.toml"), "context = 'project_bundle'\n").unwrap();
        let mut editor = ConfigEditor::new(&root, &home).unwrap();
        editor.handle(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(editor.scope, Scope::User);
        editor.handle(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        editor.draft = home.join("user_bundle").to_string_lossy().into_owned();
        editor.handle(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(editor.status.contains("shadowed"));
        assert!(std::fs::read_to_string(home.join(".config/okf.toml"))
            .unwrap()
            .contains("user_bundle"));
        assert!(editor
            .effective
            .settings
            .context
            .as_deref()
            .unwrap()
            .ends_with("project_bundle"));
    }

    #[test]
    fn config_editor_does_not_redirect_after_workspace_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let sub = root.join("sub");
        let home = temp.path().join("home");
        std::fs::create_dir_all(sub.join("bundle")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .unwrap()
            .success());
        let mut editor = ConfigEditor::new(&sub, &home).unwrap();
        assert_eq!(
            editor.target(),
            std::fs::canonicalize(&root).unwrap().join(".okf.toml")
        );
        std::fs::create_dir_all(sub.join(".config")).unwrap();
        std::fs::write(sub.join(".config/okf.toml"), "[lint]\n").unwrap();
        editor.draft = "bundle".into();
        editor.save();
        assert!(editor.status.starts_with("Not saved:"));
        assert!(!root.join(".okf.toml").exists());
        assert!(!sub.join(".okf.toml").exists());
        assert_eq!(editor.draft, "bundle");
    }
}
