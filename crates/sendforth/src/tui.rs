//! The operations in a terminal interface: choose one, fill in what it takes, and see what it would do before it does it.

use crate::operation::{ALL, Context, Definition, Effect, Outcome, find};
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block, List, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use serde_json::{Map, Value};
use std::io::Write as _;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// How long a list of CI jobs is shown before it is read again.
const REFRESH: Duration = Duration::from_secs(10);

/// How long to wait for a key before looking whether an operation has finished.
const TICK: Duration = Duration::from_millis(100);

/// What an input field holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Flag,
    List,
}

/// One thing that an operation takes.
#[derive(Clone, Debug)]
struct Field {
    name: String,
    about: String,
    kind: Kind,
    required: bool,
    text: String,
}

impl Field {
    /// The fields of an operation, from the schema of its input.
    fn of(operation: &Definition, plan: &str) -> Vec<Self> {
        let schema = (operation.input_schema)().to_value();
        let required: Vec<&str> =
            schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let properties = schema.get("properties").and_then(Value::as_object).into_iter().flatten();
        let field = |(name, property): (&String, &Value)| {
            let has = |kind: &str| {
                property["type"] == kind || property["type"].as_array().is_some_and(|kinds| kinds.iter().any(|found| found == kind))
            };
            let kind = if has("boolean") {
                Kind::Flag
            } else if has("array") {
                Kind::List
            } else {
                Kind::Text
            };
            // The plan that is on the screen is the one that the steps carry out.
            let is_plan = name == "plan" || (operation.name == "plan" && name == "output");
            let default = property["default"].as_str().unwrap_or_default();
            Self {
                name: name.clone(),
                about: property["description"].as_str().unwrap_or_default().to_owned(),
                kind,
                required: required.contains(&name.as_str()),
                text: if is_plan { plan } else { default }.to_owned(),
            }
        };
        properties.map(field).collect()
    }

    fn value(&self) -> Option<Value> {
        let text = self.text.trim();
        match self.kind {
            _ if text.is_empty() => None,
            Kind::Text => Some(text.into()),
            Kind::Flag => Some((text == "yes").into()),
            Kind::List => Some(text.split_whitespace().collect::<Vec<_>>().into()),
        }
    }
}

/// Work that the interface asks for.
#[derive(Clone, Debug)]
pub struct Request {
    /// The operation.
    pub operation: &'static str,
    input: Value,
    /// Whether to change nothing and only say what would be done.
    pub preview: bool,
}

#[derive(Clone, Debug)]
enum State {
    Ready,
    Running(Request),
    /// The preview is on the screen, and the user has not decided yet.
    Confirming(Request),
}

/// The interface, apart from the terminal and from the work it asks for.
#[derive(Debug)]
pub struct App {
    chosen: usize,
    /// The field that takes the keys, or none while the list of operations has them.
    editing: Option<usize>,
    fields: Vec<Field>,
    state: State,
    title: String,
    output: String,
    scroll: u16,
    plan: String,
    /// When to read the CI jobs again.
    refresh: Option<Instant>,
    /// Whether the user has asked to leave.
    pub done: bool,
}

impl App {
    /// The interface, which keeps its plan in the file `plan`.
    #[must_use]
    pub fn new(plan: &str) -> Self {
        let mut app = Self {
            chosen: 0,
            editing: None,
            fields: Vec::new(),
            state: State::Ready,
            title: String::new(),
            output: String::new(),
            scroll: 0,
            plan: plan.to_owned(),
            refresh: None,
            done: false,
        };
        app.choose(0);
        app
    }

    fn operation(&self) -> Option<&'static Definition> {
        ALL.get(self.chosen)
    }

    fn choose(&mut self, index: usize) {
        self.chosen = index.min(ALL.len().saturating_sub(1));
        self.fields = self.operation().map(|operation| Field::of(operation, &self.plan)).unwrap_or_default();
    }

    /// Asks for the chosen operation. One that changes something is shown first.
    #[must_use]
    pub fn start(&mut self) -> Option<Request> {
        let operation = self.operation()?;
        if let Some(missing) = self.fields.iter().position(|field| field.required && field.text.trim().is_empty()) {
            self.editing = Some(missing);
            return None;
        }
        let input: Map<String, Value> = self.fields.iter().filter_map(|field| Some((field.name.clone(), field.value()?))).collect();
        let request = Request { operation: operation.name, input: Value::Object(input), preview: operation.effect != Effect::Read };
        self.editing = None;
        self.refresh = None;
        self.state = State::Running(request.clone());
        Some(request)
    }

    /// Takes a key, and returns the work it asks for.
    #[must_use]
    pub fn press(&mut self, key: KeyEvent) -> Option<Request> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.done = true;
            return None;
        }
        match (key.code, self.state.clone()) {
            (KeyCode::PageDown, _) => self.scroll = self.scroll.saturating_add(10),
            (KeyCode::PageUp, _) => self.scroll = self.scroll.saturating_sub(10),
            (KeyCode::Char('y'), State::Confirming(request)) => {
                let request = Request { preview: false, ..request };
                self.state = State::Running(request.clone());
                return Some(request);
            }
            // Everything but a clear yes is a no.
            (_, State::Confirming(_)) => self.state = State::Ready,
            (_, State::Running(_)) => {}
            (KeyCode::Enter, State::Ready) => return self.start(),
            (code, State::Ready) => match self.editing {
                Some(index) => self.edit(index, code),
                None => match code {
                    KeyCode::Down | KeyCode::Char('j') => self.choose(self.chosen + 1),
                    KeyCode::Up | KeyCode::Char('k') => self.choose(self.chosen.saturating_sub(1)),
                    KeyCode::Tab | KeyCode::Right if !self.fields.is_empty() => self.editing = Some(0),
                    KeyCode::Char('q') | KeyCode::Esc => self.done = true,
                    _ => {}
                },
            },
        }
        None
    }

    fn edit(&mut self, index: usize, code: KeyCode) {
        let next = Some(index + 1).filter(|next| *next < self.fields.len());
        let Some(field) = self.fields.get_mut(index) else { return };
        match (code, field.kind) {
            (KeyCode::Esc, _) => self.editing = None,
            (KeyCode::Tab | KeyCode::Down, _) => self.editing = next,
            (KeyCode::BackTab | KeyCode::Up, _) => self.editing = index.checked_sub(1),
            (KeyCode::Char(' '), Kind::Flag) => field.text = if field.text == "yes" { "" } else { "yes" }.to_owned(),
            (_, Kind::Flag) => {}
            (KeyCode::Char(character), _) => field.text.push(character),
            (KeyCode::Backspace, _) => {
                field.text.pop();
            }
            _ => {}
        }
    }

    /// Shows what became of the work.
    pub fn finish(&mut self, request: Request, result: Result<Outcome>) {
        self.scroll = 0;
        self.title.clone_from(&request.operation.to_owned());
        let worked = result.is_ok();
        self.output = match result {
            Ok(outcome) => {
                if request.operation == "status" && outcome.value.get("settled") == Some(&Value::Bool(false)) {
                    self.refresh = Some(Instant::now() + REFRESH);
                }
                outcome.text
            }
            Err(error) => format!("error: {error:#}"),
        };
        self.state = if request.preview && worked { State::Confirming(request) } else { State::Ready };
    }

    /// The work that is due without a key: another look at CI jobs that still run.
    #[must_use]
    pub fn due(&mut self, now: Instant) -> Option<Request> {
        if !matches!(self.state, State::Ready) || self.editing.is_some() || self.refresh.is_none_or(|refresh| now < refresh) {
            return None;
        }
        if self.operation()?.name != "status" {
            self.refresh = None;
            return None;
        }
        self.start()
    }

    /// Draws everything.
    pub fn draw(&self, frame: &mut Frame<'_>) {
        let [body, help] = Layout::vertical([Constraint::Min(5), Constraint::Length(1)]).areas(frame.area());
        let [list, rest] = Layout::horizontal([Constraint::Length(18), Constraint::Min(20)]).areas(body);
        let rows = u16::try_from(self.fields.len()).unwrap_or(u16::MAX).saturating_add(3);
        let [form, output] = Layout::vertical([Constraint::Length(rows), Constraint::Min(3)]).areas(rest);

        let mut state = ListState::default().with_selected(Some(self.chosen));
        let names = List::new(ALL.iter().map(|operation| operation.name))
            .block(Block::bordered().title("sendforth"))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        frame.render_stateful_widget(names, list, &mut state);

        let mut lines = vec![Line::from(self.operation().map(|operation| operation.about).unwrap_or_default())];
        for (index, field) in self.fields.iter().enumerate() {
            let here = self.editing == Some(index);
            let mark = if field.required { "*" } else { "" };
            let shown = match field.kind {
                Kind::Flag => if field.text == "yes" { "[x]" } else { "[ ]" }.to_owned(),
                _ => format!("{}{}", field.text, if here { "_" } else { "" }),
            };
            let line = Line::from(format!("{}{mark}: {shown}", field.name));
            lines.push(if here { line.style(Style::new().fg(Color::Yellow)) } else { line });
        }
        frame.render_widget(Paragraph::new(lines).block(Block::bordered().title("Input")), form);

        let title = match &self.state {
            State::Running(request) => format!("{} is running", request.operation),
            State::Confirming(request) => format!("What {} would do", request.operation),
            State::Ready => self.title.clone(),
        };
        let text = Paragraph::new(Text::from(self.output.as_str())).wrap(Wrap { trim: false }).scroll((self.scroll, 0));
        frame.render_widget(text.block(Block::bordered().title(title)), output);

        let hint = match (&self.state, self.editing.and_then(|index| self.fields.get(index))) {
            (State::Confirming(_), _) => "y do it   any other key: do not".to_owned(),
            (State::Running(_), _) => "Working".to_owned(),
            (State::Ready, Some(field)) => field.about.clone(),
            (State::Ready, None) => "Up/Down choose   Tab input   Enter run   PageUp/PageDown scroll   q quit".to_owned(),
        };
        frame.render_widget(Line::from(hint).style(Style::new().fg(Color::Cyan)), help);
    }
}

fn perform(request: &Request, context: &Context) -> Result<Outcome> {
    let context = Context { dry_run: request.preview, ..context.clone() };
    let operation = find(request.operation).ok_or_else(|| anyhow::anyhow!("`{}` is not an operation", request.operation))?;
    (operation.run)(request.input.clone(), &context)
}

/// Runs the interface in this terminal until the user leaves.
///
/// # Errors
///
/// Fails when the terminal cannot be used.
pub fn run(context: &Context) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut terminal = ratatui::try_init()?;
    let result = interact(&mut terminal, context, &directory.path().join("plan.json"));
    ratatui::try_restore()?;
    result
}

fn interact(terminal: &mut DefaultTerminal, context: &Context, plan: &Path) -> Result<()> {
    let mut app = App::new(&plan.to_string_lossy());
    // The first operation is the plan, and that is what a person opens this for.
    let mut working = app.start().map(|request| background(request, context));
    while !app.done {
        terminal.draw(|frame| app.draw(frame))?;
        if let Some((request, answer)) = working.take() {
            match answer.try_recv() {
                Ok(result) => app.finish(request, result),
                Err(std::sync::mpsc::TryRecvError::Empty) => working = Some((request, answer)),
                Err(error) => app.finish(request, Err(error.into())),
            }
        }
        let mut asked = app.due(Instant::now());
        if event::poll(TICK)?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            asked = app.press(key).or(asked);
        }
        let Some(request) = asked else { continue };
        let changes = find(request.operation).is_some_and(|operation| operation.effect != Effect::Read);
        if changes && !request.preview {
            // Compilers and hooks write their progress to the terminal, so they get it to themselves.
            ratatui::try_restore()?;
            let result = perform(&request, context);
            let mut screen = std::io::stdout();
            writeln!(screen, "\nPress Enter to go back.")?;
            std::io::stdin().read_line(&mut String::new())?;
            *terminal = ratatui::try_init()?;
            app.finish(request, result);
        } else {
            working = Some(background(request, context));
        }
    }
    Ok(())
}

/// Starts work that prints nothing.
fn background(request: Request, context: &Context) -> (Request, Receiver<Result<Outcome>>) {
    let (sender, receiver) = channel();
    let (work, context) = (request.clone(), context.clone());
    // When the interface has gone, nobody is left to tell.
    std::thread::spawn(move || sender.send(perform(&work, &context)).ok());
    (request, receiver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    fn press(app: &mut App, code: KeyCode) -> Option<Request> {
        app.press(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn screen(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(110, 40)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal.backend().to_string()
    }

    fn outcome(text: &str, value: Value) -> Result<Outcome> {
        Ok(Outcome { value, text: text.to_owned(), passed: true })
    }

    #[test]
    fn every_operation_can_be_chosen_filled_in_and_run() {
        let mut app = App::new("p.json");
        for operation in ALL {
            assert!(screen(&app).contains(operation.about), "{}", operation.name);
            let schema = (operation.input_schema)().to_value();
            for field in schema["properties"].as_object().into_iter().flatten().map(|(name, _)| name) {
                assert!(app.fields.iter().any(|found| found.name == *field), "{} lacks {field}", operation.name);
            }
            // Enter goes to each required field that is still empty, and then runs.
            let mut request = press(&mut app, KeyCode::Enter);
            while request.is_none() {
                assert!(press(&mut app, KeyCode::Char('x')).is_none());
                request = press(&mut app, KeyCode::Enter);
            }
            let request = request.unwrap();
            assert_eq!((request.operation, request.preview), (operation.name, operation.effect != Effect::Read));
            for name in schema["required"].as_array().into_iter().flatten() {
                assert!(!request.input[name.as_str().unwrap()].is_null(), "{} lacks {name}", operation.name);
            }
            app.finish(request, Err(anyhow::anyhow!("not now")));
            assert!(press(&mut app, KeyCode::Down).is_none());
        }
    }

    #[test]
    fn nothing_changes_before_its_preview_is_confirmed() {
        let mut app = App::new("p.json");
        app.choose(ALL.iter().position(|operation| operation.name == "release").unwrap());
        for (answer, runs) in [(KeyCode::Char('n'), false), (KeyCode::Enter, false), (KeyCode::Char('y'), true)] {
            let preview = press(&mut app, KeyCode::Enter).unwrap();
            assert!(preview.preview);
            assert_eq!(preview.input, json!({"plan": "p.json"}));
            app.finish(preview, outcome("would push the tags v1", json!({})));
            assert!(screen(&app).contains("What release would do") && screen(&app).contains("would push the tags v1"));
            assert_eq!(press(&mut app, answer).map(|request| request.preview), runs.then_some(false));
        }
    }

    #[test]
    fn ci_jobs_are_read_again_until_they_settle() {
        let mut app = App::new("p.json");
        app.choose(ALL.iter().position(|operation| operation.name == "status").unwrap());
        let later = Instant::now() + REFRESH + REFRESH;
        let request = press(&mut app, KeyCode::Enter).unwrap();
        app.finish(request, outcome("running  ci / test", json!({"settled": false})));
        assert!(app.due(Instant::now()).is_none());
        let again = app.due(later).unwrap();
        app.finish(again, outcome("passed   ci / test", json!({"settled": true})));
        assert!(app.due(later).is_none() && screen(&app).contains("passed   ci / test"));
    }
}
