// SPDX-License-Identifier: Apache-2.0

mod banner;

use std::borrow::Cow;
use std::env;
use std::io::{self, BufRead, IsTerminal, Write};

use clap::Parser;
use datafusion::sql::sqlparser::{
    dialect::GenericDialect,
    keywords::Keyword,
    tokenizer::{Token, Tokenizer},
};
use nu_ansi_term::{Color, Style};
use reedline::{
    ColumnarMenu, Completer, CompletionResult, DefaultHinter, Emacs, Highlighter, KeyCode,
    KeyModifiers, MenuBuilder, Prompt, PromptEditMode, PromptHistorySearch, Reedline,
    ReedlineEvent, ReedlineMenu, Signal, Span, StyledText, Suggestion, ValidationResult, Validator,
    default_emacs_keybindings,
};

use crate::cli::{Format, Request};
use crate::error::{Error, Result};
use crate::output::{safe, style, supports_color};
use crate::{DEFAULT_DATABASE, Session};

const SKY: Color = Color::Rgb(136, 191, 255);
const GREEN: Color = Color::Rgb(104, 225, 198);
const VIOLET: Color = Color::Rgb(195, 167, 255);
const GOLD: Color = Color::Rgb(246, 198, 129);
const MUTED: Color = Color::Rgb(149, 165, 185);

const HELP: &str = r"SQL   End a statement with ;
  SHOW TABLES;                 List tables across all schemas
  DESCRIBE events;             Inspect columns
  SELECT * FROM events LIMIT 5;

Fluss   Press Enter to run (trailing ; optional)
  \databases                   List Fluss databases
  \use DATABASE                Switch the current database
  \tables                      List tables in the current database
  \cluster nodes | health      Inspect the cluster
  \buckets TABLE [--at TIME]   Show leaders and offsets
  \group list                  List consumer groups
  \group describe NAME --table TABLE

  \?  help    \clear  clear screen    \q  quit
  Tab  complete    Ctrl+R  search history    Ctrl+C  cancel
";

struct ShellPrompt(String);

impl ShellPrompt {
    const INDICATOR: &str = " ❯ ";
    const CONTINUATION: &str = "··· ❯ ";

    fn new(session: &Session, color: bool) -> Self {
        let mut profile = safe(&session.profile);
        if color {
            profile = SKY.bold().paint(profile).to_string();
        }
        let database = safe(&session.current_database());
        if session.initial_database.is_none() && database == DEFAULT_DATABASE {
            return Self(profile);
        }
        if !color {
            return Self(format!("{profile} / {database}"));
        }
        Self(format!(
            "{profile} {} {}",
            MUTED.paint("/"),
            GREEN.bold().paint(database)
        ))
    }

    fn rows_above_cursor(&self, input: &str, width: u16) -> usize {
        let width = usize::from(width);
        let mut lines = input.split('\n');
        let first = self.0.chars().count() + Self::INDICATOR.chars().count();
        let mut rows = (first + lines.next().unwrap_or_default().chars().count()) / width;
        for line in lines {
            rows += 1 + (Self::CONTINUATION.chars().count() + line.chars().count()) / width;
        }
        rows
    }
}

impl Prompt for ShellPrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.0)
    }
    fn render_prompt_right(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }
    fn render_prompt_indicator(&self, _: PromptEditMode) -> Cow<'_, str> {
        Cow::Borrowed(Self::INDICATOR)
    }
    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Borrowed(Self::CONTINUATION)
    }
    fn get_indicator_color(&self) -> Color {
        GREEN
    }
    fn get_prompt_multiline_color(&self) -> Color {
        MUTED
    }
    fn render_prompt_history_search_indicator(&self, search: PromptHistorySearch) -> Cow<'_, str> {
        Cow::Owned(format!("history [{}] ❯ ", search.term))
    }
}

struct Input;

#[derive(PartialEq, Eq, Debug)]
enum Line {
    Empty,
    Incomplete,
    Ready,
}

// Only detect the end of input. DataFusion receives the original text.
fn line_state(line: &str) -> Line {
    if line.trim_start().starts_with('\\') {
        return Line::Ready;
    }
    let Ok(tokens) = Tokenizer::new(&GenericDialect, line).tokenize() else {
        return Line::Incomplete;
    };
    match tokens
        .iter()
        .rev()
        .find(|t| !matches!(t, Token::Whitespace(_)))
    {
        None => Line::Empty,
        Some(Token::SemiColon) => Line::Ready,
        _ => Line::Incomplete,
    }
}

impl Validator for Input {
    fn validate(&self, line: &str) -> ValidationResult {
        match line_state(line) {
            Line::Incomplete => ValidationResult::Incomplete,
            _ => ValidationResult::Complete,
        }
    }
}

impl Highlighter for Input {
    fn highlight(&self, line: &str, _: usize) -> StyledText {
        let mut text = StyledText::new();
        if line.trim_start().starts_with('\\') {
            for part in line.split_inclusive(char::is_whitespace) {
                let style = if part.starts_with('\\') {
                    GREEN.bold()
                } else if part.starts_with('-') {
                    SKY.normal()
                } else {
                    Style::new()
                };
                text.push((style, part.into()));
            }
            return text;
        }
        let mut rest = line;
        let mut tokens = Vec::new();
        let _ = Tokenizer::new(&GenericDialect, line)
            .with_unescape(false)
            .tokenize_with_location_into_buf(&mut tokens);
        for item in tokens {
            let value = item.token.to_string();
            let Some(next) = rest.strip_prefix(&value) else {
                break;
            };
            let color = match item.token {
                Token::Word(word) if word.keyword != Keyword::NoKeyword => VIOLET.bold(),
                Token::SingleQuotedString(_) | Token::Number(..) => GOLD.normal(),
                Token::SemiColon
                | Token::Comma
                | Token::LParen
                | Token::RParen
                | Token::Mul
                | Token::Eq => MUTED.normal(),
                _ => Style::new(),
            };
            text.push((color, value));
            rest = next;
        }
        if !rest.is_empty() {
            text.push((Style::new(), rest.into()));
        }
        text
    }
}

struct Names(Vec<String>);

impl Names {
    fn for_session(session: &Session) -> Self {
        let mut names = vec![];
        if let Some(catalog) = session.context.get().and_then(|ctx| ctx.catalog("fluss")) {
            names.extend(catalog.schema_names());
            if let Some(schema) = catalog.schema(&session.current_database()) {
                names.extend(schema.table_names());
            }
        }
        Self(names)
    }
}

impl Completer for Names {
    fn complete(&mut self, line: &str, pos: usize) -> CompletionResult {
        const COMMANDS: &[&str] = &[
            r"\databases",
            r"\use",
            r"\tables",
            r"\cluster nodes",
            r"\cluster health",
            r"\buckets",
            r"\group list",
            r"\group describe",
            r"\help",
            r"\clear",
            r"\q",
        ];
        const SQL: &[&str] = &[
            "SET",
            "SELECT",
            "FROM",
            "WHERE",
            "LIMIT",
            "ORDER BY",
            "GROUP BY",
            "INSERT INTO",
            "VALUES",
            "SHOW TABLES",
            "DESCRIBE",
            "EXPLAIN",
            "JOIN",
            "ON",
            "AS",
            "DISTINCT",
            "WITH",
        ];
        let before = line[..pos].trim_start();
        let command = before.starts_with('\\');
        let choices = if command { COMMANDS } else { SQL };
        let matches_prefix = |name: &str, prefix: &str| {
            name.get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        };
        // Complete multi-word commands first, then individual names and keywords.
        let (prefix, keywords) = if choices.iter().any(|s| matches_prefix(s, before)) {
            (before, choices)
        } else {
            let word = before
                .rsplit([' ', '\t', '\n', '(', ',', '.'])
                .next()
                .unwrap_or_default();
            (word, if command { &[][..] } else { SQL })
        };
        let suggestions = keywords
            .iter()
            .copied()
            .chain(self.0.iter().map(String::as_str))
            .filter(|s| matches_prefix(s, prefix))
            .map(|name| Suggestion {
                value: name.to_owned(),
                span: Span::new(pos - prefix.len(), pos),
                append_whitespace: true,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        CompletionResult::fresh(suggestions)
    }
}

fn editor(color: bool, pinned: bool) -> Reedline {
    let mut keys = default_emacs_keybindings();
    keys.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('l'),
        ReedlineEvent::ExecuteHostCommand(r"\clear".into()),
    );
    keys.add_binding(
        KeyModifiers::NONE,
        KeyCode::Tab,
        ReedlineEvent::UntilFound(vec![
            ReedlineEvent::Menu("completion".into()),
            ReedlineEvent::MenuNext,
        ]),
    );
    let editor = Reedline::create()
        .with_ansi_colors(color)
        .with_quick_completions(true)
        .with_validator(Box::new(Input))
        .with_highlighter(Box::new(Input))
        .with_hinter(Box::new(
            DefaultHinter::default().with_style(Style::new().dimmed()),
        ))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(
            ColumnarMenu::default().with_name("completion"),
        )));
    let emacs = Emacs::new(keys);
    if pinned {
        banner::with_resize(editor, emacs)
    } else {
        editor.with_edit_mode(Box::new(emacs))
    }
}

fn trim_input(line: &str) -> &str {
    let line = line.trim();
    if line.starts_with('\\')
        && let Some(command) = line.strip_suffix(';')
    {
        // Strip the terminator before shlex removes quotes and escapes.
        let backslashes = command.bytes().rev().take_while(|&b| b == b'\\').count();
        if backslashes.is_multiple_of(2) {
            return command.trim_end();
        }
    }
    line
}

async fn dispatch(session: &Session, line: &str) -> Result<bool> {
    let Some(command) = line.strip_prefix('\\') else {
        if line_state(line) != Line::Empty {
            session.execute(Request::Sql(line.into())).await?;
        }
        return Ok(true);
    };
    match command {
        "q" => return Ok(false),
        "?" | "help" => writeln!(io::stderr().lock(), "{HELP}")?,
        _ => {
            let args =
                shlex::split(command).ok_or_else(|| Error::Usage("Unclosed quote".into()))?;
            let request = match Request::try_parse_from(args) {
                Ok(request) => request,
                Err(err) if !err.use_stderr() => {
                    write!(io::stderr().lock(), "{err}")?;
                    return Ok(true);
                }
                Err(err) => return Err(Error::Usage(err.to_string().trim_end().into())),
            };
            session.execute(request).await?;
        }
    }
    Ok(true)
}

fn read_statement(prompt: Option<&ShellPrompt>) -> io::Result<Option<String>> {
    let mut stdin = io::stdin().lock();
    let mut input = String::new();
    loop {
        if let Some(prompt) = prompt {
            if input.is_empty() {
                write!(io::stderr().lock(), "{} ❯ ", prompt.0)?;
            } else {
                write!(io::stderr().lock(), "··· ❯ ")?;
            }
        }
        if stdin.read_line(&mut input)? == 0 {
            // A script may omit its final semicolon. Ctrl+D cancels unfinished input.
            return Ok((prompt.is_none() && !input.is_empty()).then_some(input));
        }
        match line_state(&input) {
            Line::Ready => return Ok(Some(input)),
            Line::Incomplete => (),
            Line::Empty => input.clear(),
        }
    }
}

pub async fn script(session: &Session) -> Result<()> {
    while let Some(text) = read_statement(None)? {
        if !dispatch(session, trim_input(&text)).await? {
            break;
        }
    }
    Ok(())
}

pub async fn interactive(session: &Session, pin: bool) -> Result<()> {
    let cursor = io::stderr().is_terminal() && env::var("TERM").as_deref() != Ok("dumb");
    let color = cursor && supports_color(io::stderr());
    // Reedline's cursor queries go to stdout. Keep escape sequences out of redirected results.
    let editing = cursor && io::stdout().is_terminal();
    let colored_table = editing && color && session.format == Format::Table;
    let pinned = pin && colored_table;
    let mut header = banner::Header::show(session, colored_table, pinned)?;
    let mut editor = editing.then(|| editor(color, pinned));
    loop {
        let prompt = ShellPrompt::new(session, color);
        editor = editor.map(|ed| ed.with_completer(Box::new(Names::for_session(session))));
        let text = if let Some(ed) = &mut editor {
            header.resize(session, ed)?;
            match ed.read_line(&prompt)? {
                Signal::Success(text) | Signal::HostCommand(text) => text,
                Signal::CtrlD => break,
                _ => continue,
            }
        } else {
            let Some(text) = read_statement(Some(&prompt))? else {
                break;
            };
            text
        };
        let text = trim_input(&text);
        if text == r"\clear" {
            if cursor {
                header.clear()?;
            }
            continue;
        }
        match dispatch(session, text).await {
            Ok(false) => break,
            Ok(true) => (),
            Err(e @ Error::Io(_)) => return Err(e),
            Err(e) => writeln!(io::stderr().lock(), "{} {e}\n", style(color, "91", "×"))?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Line, line_state, trim_input};

    #[test]
    fn only_backslash_commands_drop_an_unescaped_terminator() {
        let command = r"\group describe billing --table shop.orders";
        assert_eq!(trim_input(&format!("{command};\n")), command);
        assert_eq!(trim_input(command), command);
        assert_eq!(trim_input(r"\clear ; "), r"\clear");
        assert_eq!(trim_input(r"\use 'shop;';"), r"\use 'shop;'");
        assert_eq!(trim_input(r"\use shop\;"), r"\use shop\;");
        assert_eq!(trim_input(r"\use shop\\;"), r"\use shop\\");
        assert_eq!(trim_input("SELECT ';';"), "SELECT ';';");
    }

    #[test]
    fn only_a_terminator_outside_literals_and_comments_submits_sql() {
        assert_eq!(line_state("SELECT 'a;"), Line::Incomplete);
        assert_eq!(line_state("SELECT ';' /* ; */"), Line::Incomplete);
        assert_eq!(line_state("SELECT 1 -- ;"), Line::Incomplete);
        assert_eq!(line_state("SELECT 'a;''b'; -- ok"), Line::Ready);
        assert_eq!(line_state("/* ; */"), Line::Empty);
    }
}
