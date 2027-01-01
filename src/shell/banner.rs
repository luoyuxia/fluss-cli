// SPDX-License-Identifier: Apache-2.0

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use nu_ansi_term::Style;
use reedline::{EditMode, Emacs, PromptEditMode, Reedline, ReedlineEvent, ReedlineRawEvent};

use super::{GREEN, MUTED, SKY, ShellPrompt};
use crate::Session;
use crate::output::safe;

const TITLE: &str = "fluss-cli";
const LOGO: &str = include_str!("logo.txt");
// Reserve only the connection line. The welcome mark scrolls with the results.
const PIN: &str = "\x1b[2;r";
const HOME: &str = "\x1b[2;1H";

pub(super) struct Header {
    pinned: Option<(u16, u16)>,
}

impl Header {
    pub fn show(session: &Session, welcome: bool, pin: bool) -> io::Result<Self> {
        let mut out = io::stderr().lock();
        let size = terminal::size().unwrap_or_default();
        let header = Header {
            pinned: pin.then_some(size),
        };
        if pin {
            execute!(out, EnterAlternateScreen)?;
            write!(out, "\x1b[H\x1b[2J")?;
            draw(&mut out, session, size.0)?;
            write!(out, "{PIN}{HOME}")?;
        } else {
            writeln!(
                out,
                "\n{TITLE}    \\? help\n● {} · {}",
                safe(&session.profile),
                safe(&session.server)
            )?;
        }
        if welcome && size.0 >= 42 && size.1 >= 16 {
            writeln!(out)?;
            for line in LOGO.lines() {
                writeln!(out, "  {line}")?;
            }
        }
        writeln!(out)?;
        Ok(header)
    }

    pub fn clear(&self) -> io::Result<()> {
        let home = if self.pinned.is_some() {
            HOME
        } else {
            "\x1b[H"
        };
        write!(io::stderr().lock(), "{home}\x1b[J")
    }

    pub fn resize(&mut self, session: &Session, editor: &Reedline) -> io::Result<()> {
        let Some(previous) = self.pinned else {
            return Ok(());
        };
        let size = terminal::size()?;
        if size == previous {
            return Ok(());
        }

        // Terminals may reset scroll margins and displace the prompt on resize.
        let mut out = io::stderr().lock();
        write!(out, "\x1b7\x1b[H\x1b[2K")?;
        draw(&mut out, session, size.0)?;
        write!(out, "{PIN}\x1b8")?;
        self.pinned = Some(size);

        // When rows disappear above a wrapped prompt its saved row becomes stale.
        // Resume at the first row of the old input.
        if size.1 < previous.1 && previous.0 > 0 {
            let input = &editor.current_buffer_contents()[..editor.current_insertion_point()];
            let rows = ShellPrompt::new(session, false).rows_above_cursor(input, previous.0);
            if rows > 0 {
                write!(out, "\x1b[{rows}F")?;
            }
        }
        Ok(())
    }
}

impl Drop for Header {
    fn drop(&mut self) {
        if self.pinned.is_some() {
            let mut out = io::stderr().lock();
            let _ = write!(out, "\x1b[r");
            let _ = execute!(out, LeaveAlternateScreen);
        }
    }
}

fn draw(out: &mut impl Write, session: &Session, width: u16) -> io::Result<()> {
    let width = usize::from(width);
    let bold = Style::new().bold();
    let profile = safe(&session.profile);
    let server = safe(&session.server);
    let compact = TITLE.len() + 5 + profile.len();
    let connection = 2 + profile.len() + 3 + server.len();
    let full = TITLE.len() + 3 + connection;
    let title = bold.paint(TITLE);
    let profile = format!("{} {}", GREEN.paint("●"), bold.paint(&profile));
    let address = MUTED.paint(format!("· {server}"));
    if width > full {
        write!(out, "{title}   {profile} {address}")?;
        if width > full + 10 {
            write!(out, "   {} {}", SKY.paint(r"\?"), MUTED.paint("help"))?;
        }
    } else if width > connection {
        write!(out, "{profile} {address}")?;
    } else if width > compact {
        write!(out, "{title}   {profile}")?;
    } else if width > TITLE.len() {
        write!(out, "{title}")?;
    }
    Ok(())
}

// Suspend the prompt after the current input batch. The alternate screen
// doesn't reflow wrapped lines, so a normal Resize can leave a duplicate prompt.
struct PinnedMode {
    emacs: Emacs,
    resize: Arc<AtomicBool>,
}

pub(super) fn with_resize(editor: Reedline, emacs: Emacs) -> Reedline {
    let resize = Arc::new(AtomicBool::new(false));
    editor
        .with_frame_painter(true)
        .with_break_signal(resize.clone())
        .with_edit_mode(Box::new(PinnedMode { emacs, resize }))
}

impl EditMode for PinnedMode {
    fn parse_event(&mut self, event: ReedlineRawEvent) -> ReedlineEvent {
        match self.emacs.parse_event(event) {
            ReedlineEvent::Resize(..) => {
                self.resize.store(true, Ordering::Relaxed);
                ReedlineEvent::None
            }
            event => event,
        }
    }

    fn edit_mode(&self) -> PromptEditMode {
        self.emacs.edit_mode()
    }
}
