//! Startup choice for an account already present in Codex auth storage.

use std::io;

use crossterm::event;
use crossterm::event::Event;
use crossterm::event::KeyCode;
use crossterm::event::KeyEventKind;
use crossterm::execute;
use crossterm::terminal::EnterAlternateScreen;
use crossterm::terminal::LeaveAlternateScreen;
use crossterm::terminal::disable_raw_mode;
use crossterm::terminal::enable_raw_mode;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::style::Modifier;
use ratatui::style::Style;
use ratatui::widgets::Block;
use ratatui::widgets::Borders;
use ratatui::widgets::List;
use ratatui::widgets::ListItem;
use ratatui::widgets::ListState;
use ratatui::widgets::Paragraph;
use ratatui::widgets::StatefulWidget;
use ratatui::widgets::Widget;
use ratatui::widgets::Wrap;

use crate::startup_preflight::StartupAccount;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StartupAccountChoice {
    Proceed,
    Logout,
}

pub(crate) fn select_startup_account(account: &StartupAccount) -> io::Result<StartupAccountChoice> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if let Err(error) = execute!(stdout, EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(error);
    }

    let mut terminal = match Terminal::new(CrosstermBackend::new(stdout)) {
        Ok(terminal) => terminal,
        Err(error) => {
            let mut stdout = io::stdout();
            let _ = execute!(stdout, LeaveAlternateScreen);
            let _ = disable_raw_mode();
            return Err(error);
        }
    };
    let result = run_picker(&mut terminal, account);
    let leave_result = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let raw_mode_result = disable_raw_mode();
    match (result, leave_result, raw_mode_result) {
        (Err(error), _, _) => Err(error),
        (Ok(_), Err(error), _) | (Ok(_), Ok(()), Err(error)) => Err(error),
        (Ok(choice), Ok(()), Ok(())) => Ok(choice),
    }
}

fn run_picker(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    account: &StartupAccount,
) -> io::Result<StartupAccountChoice> {
    let mut selected = 0usize;
    loop {
        terminal.draw(|frame| {
            let area = frame.area();
            let block = Block::default()
                .title(" Codex account ")
                .borders(Borders::ALL);
            let inner = block.inner(area);
            block.render(area, frame.buffer_mut());
            let content = ratatui::layout::Layout::vertical([
                ratatui::layout::Constraint::Length(2),
                ratatui::layout::Constraint::Length(1),
                ratatui::layout::Constraint::Length(3),
                ratatui::layout::Constraint::Min(2),
                ratatui::layout::Constraint::Length(2),
            ])
            .margin(1)
            .split(inner);
            Paragraph::new("A saved account is available. Choose whether to keep using it or log out before startup.")
                .wrap(Wrap { trim: true })
                .render(content[0], frame.buffer_mut());
            Paragraph::new(format!("Saved account: {}", account.label))
                .style(Style::default().add_modifier(Modifier::BOLD))
                .render(content[1], frame.buffer_mut());
            let options = List::new([
                ListItem::new("Proceed with this account"),
                ListItem::new("Log out and remove the saved account"),
            ])
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
            .highlight_symbol("› ");
            let mut state = ListState::default().with_selected(Some(selected));
            StatefulWidget::render(options, content[2], frame.buffer_mut(), &mut state);
            Paragraph::new("↑/↓ choose · Enter select · Esc proceed")
                .style(Style::default().add_modifier(Modifier::DIM))
                .render(content[4], frame.buffer_mut());
        })?;
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => selected = 0,
                KeyCode::Down | KeyCode::Char('j') => selected = 1,
                KeyCode::Char('1') => return Ok(StartupAccountChoice::Proceed),
                KeyCode::Char('2') => return Ok(StartupAccountChoice::Logout),
                KeyCode::Enter => {
                    return Ok(if selected == 0 {
                        StartupAccountChoice::Proceed
                    } else {
                        StartupAccountChoice::Logout
                    });
                }
                KeyCode::Esc => return Ok(StartupAccountChoice::Proceed),
                KeyCode::Char('c') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "account selection cancelled",
                    ));
                }
                _ => {}
            }
        }
    }
}
