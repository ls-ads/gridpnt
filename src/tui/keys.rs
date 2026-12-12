//! Every key the interface answers to, in one table. (NAV-001, NAV-005)
//!
//! The handlers in `app` find out what a key does by looking it up here,
//! and the `?` overlay is written from here, so a key cannot work without
//! being listed, nor be listed without working. Keys are fixed and not
//! configurable. (NAV-004)

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Where a key is pressed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Catalog,
    Result,
    /// The agent review queue, view 2.
    Review,
    /// The whole-cell or whole-message view.
    Cell,
    /// The line typed at the bottom: `:`, `/` or `f`.
    Prompt,
    /// The keys overlay itself, which any key not listed for it closes.
    Help,
    /// The typed confirmation of a write.
    Confirm,
}

impl Pane {
    pub const ALL: [Pane; 7] = [
        Pane::Catalog,
        Pane::Result,
        Pane::Review,
        Pane::Cell,
        Pane::Prompt,
        Pane::Help,
        Pane::Confirm,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Pane::Catalog => "catalog",
            Pane::Result => "result",
            Pane::Review => "agent review",
            Pane::Cell => "whole cell",
            Pane::Prompt => "prompt",
            Pane::Help => "keys",
            Pane::Confirm => "confirm write",
        }
    }
}

/// One key press. Shift is not part of it: `G` arrives as the character
/// `G`, with or without the Shift flag depending on the terminal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stroke {
    pub code: KeyCode,
    pub ctrl: bool,
}

impl Stroke {
    pub fn of(key: KeyEvent) -> Stroke {
        Stroke {
            code: key.code,
            ctrl: key.modifiers.contains(KeyModifiers::CONTROL),
        }
    }

    /// The key event a terminal sends for this stroke.
    pub fn event(self) -> KeyEvent {
        let modifiers = if self.ctrl {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        };
        KeyEvent::new(self.code, modifiers)
    }

    fn name(self) -> String {
        let key = match self.code {
            KeyCode::Char(c) => c.to_string(),
            KeyCode::Enter => "Enter".into(),
            KeyCode::Esc => "Esc".into(),
            KeyCode::Tab => "Tab".into(),
            KeyCode::BackTab => "Shift-Tab".into(),
            KeyCode::Backspace => "Backspace".into(),
            KeyCode::Left => "Left".into(),
            KeyCode::Right => "Right".into(),
            KeyCode::Up => "Up".into(),
            KeyCode::Down => "Down".into(),
            other => format!("{other:?}"),
        };
        if self.ctrl { format!("Ctrl-{key}") } else { key }
    }
}

/// What a key does. The handlers decide how each works in each pane.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    // Moving, in every pane.
    Down,
    Up,
    HalfDown,
    HalfUp,
    Top,
    Bottom,
    // Everywhere in the data view.
    Quit,
    CancelOrQuit,
    Refresh,
    Help,
    QueryPrompt,
    SearchPrompt,
    NextMatch,
    PrevMatch,
    OtherPane,
    CatalogPane,
    ResultPane,
    NextView,
    PrevView,
    OpenReview,
    StatusNote,
    // Catalog.
    Open,
    Shut,
    Preview,
    Reload,
    Copy,
    CopyMore,
    Erd,
    // Result.
    ColLeft,
    ColRight,
    FirstCol,
    LastCol,
    Inspect,
    CopyColumnName,
    Select,
    EndSelection,
    Sort,
    Filter,
    ClearFilter,
    // Review queue.
    Run,
    Edit,
    Reject,
    // Review queue and whole-cell view.
    Close,
    // Prompt and write confirmation.
    Submit,
    Leave,
    Backspace,
    DeleteWord,
    Clear,
    Editor,
}

impl Command {
    /// Every command, so a test can check each has a key.
    pub const ALL: [Command; 49] = [
        Command::Down,
        Command::Up,
        Command::HalfDown,
        Command::HalfUp,
        Command::Top,
        Command::Bottom,
        Command::Quit,
        Command::CancelOrQuit,
        Command::Refresh,
        Command::Help,
        Command::QueryPrompt,
        Command::SearchPrompt,
        Command::NextMatch,
        Command::PrevMatch,
        Command::OtherPane,
        Command::CatalogPane,
        Command::ResultPane,
        Command::NextView,
        Command::PrevView,
        Command::OpenReview,
        Command::StatusNote,
        Command::Open,
        Command::Shut,
        Command::Preview,
        Command::Reload,
        Command::Copy,
        Command::CopyMore,
        Command::Erd,
        Command::ColLeft,
        Command::ColRight,
        Command::FirstCol,
        Command::LastCol,
        Command::Inspect,
        Command::CopyColumnName,
        Command::Select,
        Command::EndSelection,
        Command::Sort,
        Command::Filter,
        Command::ClearFilter,
        Command::Run,
        Command::Edit,
        Command::Reject,
        Command::Close,
        Command::Submit,
        Command::Leave,
        Command::Backspace,
        Command::DeleteWord,
        Command::Clear,
        Command::Editor,
    ];
}

/// A key, or a short sequence of keys, and what it does in some panes.
pub struct Binding {
    /// Where it works, and so in whose `?` list it appears.
    pub panes: &'static [Pane],
    /// Each way to type it; most have one.
    pub keys: &'static [&'static [Stroke]],
    pub command: Command,
    /// What it does, as the `?` overlay says it.
    pub what: &'static str,
}

const fn key(c: char) -> Stroke {
    Stroke {
        code: KeyCode::Char(c),
        ctrl: false,
    }
}

const fn ctrl(c: char) -> Stroke {
    Stroke {
        code: KeyCode::Char(c),
        ctrl: true,
    }
}

const fn named(code: KeyCode) -> Stroke {
    Stroke { code, ctrl: false }
}

const ENTER: Stroke = named(KeyCode::Enter);
const ESC: Stroke = named(KeyCode::Esc);

use Pane::{Catalog, Cell, Confirm, Help, Prompt, Result, Review};

/// The two panes of the data view.
const DATA: &[Pane] = &[Catalog, Result];
/// Where the cursor or the text moves.
const MOVING: &[Pane] = &[Catalog, Result, Review, Cell, Help];
/// Where `?` can be pressed.
const LISTED: &[Pane] = &[Catalog, Result, Review, Cell];

/// Every binding. Those that work in one pane come in that pane's group;
/// `?` lists a pane's own keys before the ones it shares.
pub const BINDINGS: &[Binding] = &[
    // Catalog.
    Binding {
        panes: &[Catalog],
        keys: &[&[key('l')], &[named(KeyCode::Right)]],
        command: Command::Open,
        what: "open, or step into what is open",
    },
    Binding {
        panes: &[Catalog],
        keys: &[&[key('h')], &[named(KeyCode::Left)]],
        command: Command::Shut,
        what: "close, or go up to the parent",
    },
    Binding {
        panes: &[Catalog],
        keys: &[&[ENTER]],
        command: Command::Preview,
        what: "preview the table",
    },
    Binding {
        panes: &[Catalog],
        keys: &[&[key('y')]],
        command: Command::Copy,
        what: "copy the qualified name",
    },
    Binding {
        panes: &[Catalog],
        keys: &[&[key('Y')]],
        command: Command::CopyMore,
        what: "copy a SELECT of the table",
    },
    Binding {
        panes: &[Catalog],
        keys: &[&[key('E')]],
        command: Command::Erd,
        what: "copy an ERD (Mermaid) of the table, or of a schema's tables",
    },
    Binding {
        panes: &[Catalog],
        keys: &[&[key('R')]],
        command: Command::Reload,
        what: "re-read from the database",
    },
    // Result.
    Binding {
        panes: &[Result],
        keys: &[&[key('l')], &[key('w')], &[named(KeyCode::Right)]],
        command: Command::ColRight,
        what: "next column",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('h')], &[key('b')], &[named(KeyCode::Left)]],
        command: Command::ColLeft,
        what: "previous column",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('0')]],
        command: Command::FirstCol,
        what: "first column",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('$')]],
        command: Command::LastCol,
        what: "last column",
    },
    Binding {
        panes: &[Result],
        keys: &[&[ENTER]],
        command: Command::Inspect,
        what: "show the whole cell, nested values laid out",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('y')]],
        command: Command::Copy,
        what: "copy the cell, or the selected cells",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('Y')]],
        command: Command::CopyMore,
        what: "copy the row",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('c')]],
        command: Command::CopyColumnName,
        what: "copy the column's name",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('v')]],
        command: Command::Select,
        what: "start or end a selection of cells",
    },
    Binding {
        panes: &[Result],
        keys: &[&[ESC]],
        command: Command::EndSelection,
        what: "end the selection",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('s')]],
        command: Command::Sort,
        what: "sort by the column (▲, ▼, off)",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('f')]],
        command: Command::Filter,
        what: "filter the rows as you type",
    },
    Binding {
        panes: &[Result],
        keys: &[&[key('F')]],
        command: Command::ClearFilter,
        what: "clear the filter",
    },
    // Review queue.
    Binding {
        panes: &[Review],
        keys: &[&[ENTER], &[key('r')]],
        command: Command::Run,
        what: "run the statement (a write asks to confirm)",
    },
    Binding {
        panes: &[Review],
        keys: &[&[key('e')]],
        command: Command::Edit,
        what: "edit the statement at the : prompt",
    },
    Binding {
        panes: &[Review],
        keys: &[&[key('x')], &[key('d')]],
        command: Command::Reject,
        what: "reject the proposal",
    },
    Binding {
        panes: &[Review],
        keys: &[&[key('y')]],
        command: Command::Copy,
        what: "copy the statement",
    },
    Binding {
        panes: &[Review],
        keys: &[&[key('R')]],
        command: Command::Reload,
        what: "reload the queue",
    },
    Binding {
        panes: &[Review],
        keys: &[&[key('q')], &[ESC]],
        command: Command::Close,
        what: "close the queue",
    },
    // Whole cell or message.
    Binding {
        panes: &[Cell],
        keys: &[&[key('y')]],
        command: Command::Copy,
        what: "copy all of it",
    },
    Binding {
        panes: &[Cell],
        keys: &[&[key('q')], &[ESC], &[ENTER]],
        command: Command::Close,
        what: "close the view",
    },
    // Moving, wherever there is something to move through.
    Binding {
        panes: MOVING,
        keys: &[&[key('j')], &[named(KeyCode::Down)]],
        command: Command::Down,
        what: "down (5j: five down)",
    },
    Binding {
        panes: MOVING,
        keys: &[&[key('k')], &[named(KeyCode::Up)]],
        command: Command::Up,
        what: "up",
    },
    Binding {
        panes: MOVING,
        keys: &[&[ctrl('d')]],
        command: Command::HalfDown,
        what: "half a page down",
    },
    Binding {
        panes: MOVING,
        keys: &[&[ctrl('u')]],
        command: Command::HalfUp,
        what: "half a page up",
    },
    Binding {
        panes: MOVING,
        keys: &[&[key('g'), key('g')]],
        command: Command::Top,
        what: "to the top (12gg: to line 12)",
    },
    Binding {
        panes: MOVING,
        keys: &[&[key('G')]],
        command: Command::Bottom,
        what: "to the bottom (12G: to line 12)",
    },
    // The data view.
    Binding {
        panes: DATA,
        keys: &[&[key('/')]],
        command: Command::SearchPrompt,
        what: "search this pane as you type",
    },
    Binding {
        panes: DATA,
        keys: &[&[key('n')]],
        command: Command::NextMatch,
        what: "next match",
    },
    Binding {
        panes: DATA,
        keys: &[&[key('N')]],
        command: Command::PrevMatch,
        what: "previous match",
    },
    Binding {
        panes: DATA,
        keys: &[&[key(':')]],
        command: Command::QueryPrompt,
        what: "run a query; :w FILE exports .csv .json .md",
    },
    Binding {
        panes: DATA,
        keys: &[&[named(KeyCode::Tab)], &[named(KeyCode::BackTab)]],
        command: Command::OtherPane,
        what: "the other pane",
    },
    Binding {
        panes: DATA,
        keys: &[&[ctrl('w'), key('w')]],
        command: Command::OtherPane,
        what: "the other pane, as Tab",
    },
    Binding {
        panes: DATA,
        keys: &[&[ctrl('w'), key('h')]],
        command: Command::CatalogPane,
        what: "the catalog pane",
    },
    Binding {
        panes: DATA,
        keys: &[&[ctrl('w'), key('l')]],
        command: Command::ResultPane,
        what: "the result pane",
    },
    Binding {
        panes: DATA,
        keys: &[&[key('a')]],
        command: Command::OpenReview,
        what: "the agent review queue (view 2)",
    },
    Binding {
        panes: DATA,
        keys: &[&[key('g'), key('<')]],
        command: Command::StatusNote,
        what: "show the status line's message in full",
    },
    Binding {
        panes: DATA,
        keys: &[&[key('q')]],
        command: Command::Quit,
        what: "quit",
    },
    // Views.
    Binding {
        panes: &[Catalog, Result, Review],
        keys: &[&[key('g'), key('t')]],
        command: Command::NextView,
        what: "next view (2gt: view 2)",
    },
    Binding {
        panes: &[Catalog, Result, Review],
        keys: &[&[key('g'), key('T')]],
        command: Command::PrevView,
        what: "previous view",
    },
    // Everywhere a key is not being typed into a line.
    Binding {
        panes: LISTED,
        keys: &[&[key('?')]],
        command: Command::Help,
        what: "these keys",
    },
    Binding {
        panes: MOVING,
        keys: &[&[ctrl('c')]],
        command: Command::CancelOrQuit,
        what: "cancel what is running, else quit",
    },
    Binding {
        panes: MOVING,
        keys: &[&[ctrl('l')]],
        command: Command::Refresh,
        what: "redraw; re-read the colours and the queue",
    },
    // The prompt, opened from the data view.
    Binding {
        panes: &[Prompt],
        keys: &[&[ENTER]],
        command: Command::Submit,
        what: "run the query, keep the match or filter",
    },
    Binding {
        panes: &[Prompt],
        keys: &[&[ESC], &[ctrl('c')]],
        command: Command::Leave,
        what: "leave the prompt, putting the cursor back",
    },
    Binding {
        panes: &[Prompt],
        keys: &[&[named(KeyCode::Backspace)]],
        command: Command::Backspace,
        what: "delete a character; on an empty line, leave",
    },
    Binding {
        panes: &[Prompt],
        keys: &[&[ctrl('w')]],
        command: Command::DeleteWord,
        what: "delete the word before the cursor",
    },
    Binding {
        panes: &[Prompt],
        keys: &[&[ctrl('u')]],
        command: Command::Clear,
        what: "clear the line",
    },
    Binding {
        panes: &[Prompt],
        keys: &[&[ctrl('e')]],
        command: Command::Editor,
        what: "edit the query in $EDITOR (at :)",
    },
    // Confirming a write. The dialog says what to type.
    Binding {
        panes: &[Confirm],
        keys: &[&[ENTER]],
        command: Command::Submit,
        what: "run the write, once its name is typed",
    },
    Binding {
        panes: &[Confirm],
        keys: &[&[ESC], &[ctrl('c')]],
        command: Command::Leave,
        what: "cancel the write",
    },
    Binding {
        panes: &[Confirm],
        keys: &[&[named(KeyCode::Backspace)]],
        command: Command::Backspace,
        what: "delete a typed character",
    },
    Binding {
        panes: &[Confirm],
        keys: &[&[ctrl('u')]],
        command: Command::Clear,
        what: "clear what was typed",
    },
];

/// What the keys typed so far mean in a pane.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lookup {
    Command(Command),
    /// The start of a longer binding, such as the `g` of `gg`.
    Prefix,
    Nothing,
}

pub fn lookup(pane: Pane, typed: &[Stroke]) -> Lookup {
    let mut prefix = false;
    for binding in BINDINGS.iter().filter(|b| b.panes.contains(&pane)) {
        for keys in binding.keys {
            if *keys == typed {
                return Lookup::Command(binding.command);
            }
            prefix |= keys.len() > typed.len() && keys.starts_with(typed);
        }
    }
    if prefix { Lookup::Prefix } else { Lookup::Nothing }
}

/// A binding's keys as the overlay writes them: `j Down`, `gg`, `Ctrl-w h`.
pub fn label(binding: &Binding) -> String {
    let ways: Vec<String> = binding
        .keys
        .iter()
        .map(|strokes| {
            let mut way = String::new();
            for (i, stroke) in strokes.iter().enumerate() {
                // `Ctrl-w h` needs the space; `gg` and `g<` read better without.
                if i > 0 && strokes[i - 1].ctrl {
                    way.push(' ');
                }
                way.push_str(&stroke.name());
            }
            way
        })
        .collect();
    ways.join(" ")
}

/// The footer's key hints for `pane`, when it has nothing else to say
/// (IFACE-036): the first key of each of a few commands, from this table,
/// so a hint cannot name a key that does something else.
pub fn hints(pane: Pane) -> String {
    const HINTED: [(Command, &str); 5] = [
        (Command::Help, "keys"),
        (Command::QueryPrompt, "query"),
        (Command::SearchPrompt, "search"),
        (Command::OtherPane, "pane"),
        (Command::Quit, "quit"),
    ];
    HINTED
        .iter()
        .filter_map(|(command, word)| {
            let binding = BINDINGS
                .iter()
                .find(|b| b.command == *command && b.panes.contains(&pane))?;
            let first = binding.keys.first()?;
            let key: Vec<String> = first.iter().map(|stroke| stroke.name()).collect();
            Some(format!("{} {word}", key.join("")))
        })
        .collect::<Vec<_>>()
        .join("  ")
}

/// Width of the keys column in the overlay.
const LABEL_WIDTH: usize = 13;

/// One binding's line in the overlay.
pub fn help_line(binding: &Binding) -> String {
    format!("  {:<LABEL_WIDTH$} {}", label(binding), binding.what)
}

/// The bindings `?` lists in `pane`: its own first, then those it shares,
/// then, in the data view, the prompt's.
pub fn listed(pane: Pane) -> Vec<&'static Binding> {
    let own = BINDINGS.iter().filter(|b| b.panes == [pane]);
    let shared = BINDINGS.iter().filter(|b| b.panes.len() > 1 && b.panes.contains(&pane));
    let prompt = BINDINGS.iter().filter(|b| DATA.contains(&pane) && b.panes == [Prompt]);
    own.chain(shared).chain(prompt).collect()
}

/// The text of the `?` overlay for `pane`.
pub fn help(pane: Pane) -> String {
    let mut text = String::new();
    let mut section = "";
    for binding in listed(pane) {
        let heading = if binding.panes == [pane] {
            pane.name()
        } else if binding.panes == [Prompt] {
            "at the : / f prompt"
        } else {
            "here and elsewhere"
        };
        if heading != section {
            if !section.is_empty() {
                text.push('\n');
            }
            text.push_str(heading);
            text.push('\n');
            section = heading;
        }
        text.push_str(&help_line(binding));
        text.push('\n');
    }
    text.push_str("\nA number before a motion repeats it.");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Command::ALL` holds every command: this match has no catch-all,
    /// so a new command does not compile until it is placed here too.
    #[test]
    fn all_holds_every_command() {
        fn place(command: Command) -> usize {
            use Command::*;
            match command {
                Down => 0,
                Up => 1,
                HalfDown => 2,
                HalfUp => 3,
                Top => 4,
                Bottom => 5,
                Quit => 6,
                CancelOrQuit => 7,
                Refresh => 8,
                Help => 9,
                QueryPrompt => 10,
                SearchPrompt => 11,
                NextMatch => 12,
                PrevMatch => 13,
                OtherPane => 14,
                CatalogPane => 15,
                ResultPane => 16,
                NextView => 17,
                PrevView => 18,
                OpenReview => 19,
                StatusNote => 20,
                Open => 21,
                Shut => 22,
                Preview => 23,
                Reload => 24,
                Copy => 25,
                CopyMore => 26,
                Erd => 27,
                ColLeft => 28,
                ColRight => 29,
                FirstCol => 30,
                LastCol => 31,
                Inspect => 32,
                CopyColumnName => 33,
                Select => 34,
                EndSelection => 35,
                Sort => 36,
                Filter => 37,
                ClearFilter => 38,
                Run => 39,
                Edit => 40,
                Reject => 41,
                Close => 42,
                Submit => 43,
                Leave => 44,
                Backspace => 45,
                DeleteWord => 46,
                Clear => 47,
                Editor => 48,
            }
        }
        for (i, command) in Command::ALL.iter().enumerate() {
            assert_eq!(place(*command), i, "{command:?}");
        }
    }

    #[test]
    fn labels_read_as_typed() {
        let label_of = |command| label(BINDINGS.iter().find(|b| b.command == command).unwrap());
        assert_eq!(label_of(Command::Top), "gg");
        assert_eq!(label_of(Command::CatalogPane), "Ctrl-w h");
        assert_eq!(label_of(Command::Down), "j Down");
        assert_eq!(label_of(Command::OtherPane), "Tab Shift-Tab");
    }
}
