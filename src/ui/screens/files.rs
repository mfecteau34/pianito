//! Start screen: the list of tuning files, with a form to create or edit one
//! (name + free multi-line description) and a delete confirmation.
//!
//! The screen only edits its own state and reports what the user asked for
//! as a [`FilesAction`]; `App` does the saving, deleting and opening.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap},
};

use crate::tuning::tuning_file::TuningFile;
use crate::ui::screens::file_settings::{ProfileChoice, SettingsForm};
use crate::ui::theme::Theme;

/// What the user asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum FilesAction {
    /// Nothing to do outside the screen.
    None,
    /// Open the file at this list index.
    Open(usize),
    /// Create a file.
    Create {
        /// Name typed.
        name: String,
        /// Description typed.
        description: String,
    },
    /// Rename / redescribe the file at this list index.
    Update {
        /// List index.
        index: usize,
        /// Name typed.
        name: String,
        /// Description typed.
        description: String,
    },
    /// Delete the file at this list index (already confirmed).
    Delete(usize),
    /// Open the settings form for the file at this list index (`App`
    /// supplies the saved profiles, then calls
    /// [`FilesScreen::start_settings`]).
    EditSettings(usize),
    /// Save these settings into the file at this list index.
    SaveSettings {
        /// List index.
        index: usize,
        /// The new settings.
        settings: crate::tuning::tuning_file::TuningSettings,
        /// Profiles to rename: (current link, new name).
        renames: Vec<(crate::tuning::tuning_file::ProfileRef, String)>,
        /// Profiles to delete.
        deletions: Vec<crate::tuning::tuning_file::ProfileRef>,
    },
    /// The settings form was closed without saving.
    SettingsCancelled,
    /// Quit pianito.
    Quit,
}

/// One list entry: the file and, if any, a one-line note about its
/// unfinished tuning.
#[derive(Debug, Clone)]
pub struct FileEntry {
    /// The tuning file.
    pub file: TuningFile,
    /// E.g. "Concert, 12/88 done, Nov 28 14:02".
    pub unfinished: Option<String>,
}

/// A text being typed: one line (`multiline = false`) or several.
#[derive(Debug, Clone, Default)]
pub struct TextField {
    text: String,
    /// Cursor, in characters from the start.
    cursor: usize,
    multiline: bool,
}

impl TextField {
    /// A field holding `text`, cursor at the end.
    pub fn new(text: &str, multiline: bool) -> Self {
        Self {
            text: text.to_string(),
            cursor: text.chars().count(),
            multiline,
        }
    }

    /// The text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Cursor position, in characters.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    fn byte_at(&self, char_index: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_index)
            .map(|(b, _)| b)
            .unwrap_or(self.text.len())
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    /// (line, column) of the cursor, in characters.
    fn line_col(&self) -> (usize, usize) {
        let before: String = self.text.chars().take(self.cursor).collect();
        let line = before.matches('\n').count();
        let col = before
            .rsplit('\n')
            .next()
            .map(|l| l.chars().count())
            .unwrap_or(0);
        (line, col)
    }

    /// Character index of (line, col), col clamped to the line's length.
    fn index_of(&self, line: usize, col: usize) -> usize {
        let mut index = 0;
        for (i, l) in self.text.split('\n').enumerate() {
            let n = l.chars().count();
            if i == line {
                return index + col.min(n);
            }
            index += n + 1;
        }
        self.len()
    }

    fn insert(&mut self, c: char) {
        let at = self.byte_at(self.cursor);
        self.text.insert(at, c);
        self.cursor += 1;
    }

    /// Apply an editing key. Returns `true` if the key was used.
    pub fn handle(&mut self, key: &KeyEvent) -> bool {
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if c != '\n' && c != '\r' {
                    self.insert(c);
                }
            }
            KeyCode::Enter if self.multiline => self.insert('\n'),
            KeyCode::Backspace if self.cursor > 0 => {
                let at = self.byte_at(self.cursor - 1);
                self.text.remove(at);
                self.cursor -= 1;
            }
            KeyCode::Delete if self.cursor < self.len() => {
                let at = self.byte_at(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.len()),
            KeyCode::Home => {
                let (line, _) = self.line_col();
                self.cursor = self.index_of(line, 0);
            }
            KeyCode::End => {
                let (line, _) = self.line_col();
                self.cursor = self.index_of(line, usize::MAX);
            }
            KeyCode::Up if self.multiline => {
                let (line, col) = self.line_col();
                if line > 0 {
                    self.cursor = self.index_of(line - 1, col);
                }
            }
            KeyCode::Down if self.multiline => {
                let (line, col) = self.line_col();
                self.cursor = self.index_of(line + 1, col);
            }
            _ => return false,
        }
        true
    }

    /// The text cut into rows of `width` characters (each line wrapped),
    /// and the cursor's (row, column) among them.
    fn rows(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let (line, col) = self.line_col();
        let mut rows = Vec::new();
        let mut cursor = (0, 0);
        for (i, l) in self.text.split('\n').enumerate() {
            let chars: Vec<char> = l.chars().collect();
            let first_row = rows.len();
            if chars.is_empty() {
                rows.push(String::new());
            }
            for chunk in chars.chunks(width) {
                rows.push(chunk.iter().collect());
            }
            if i == line {
                // A cursor at the very end of a full row goes to the next one.
                let r = col / width;
                if first_row + r >= rows.len() {
                    rows.push(String::new());
                }
                cursor = (first_row + r, col % width);
            }
        }
        (rows, cursor)
    }
}

/// The create/edit form.
#[derive(Debug, Clone)]
struct Form {
    /// `Some(index)` when editing an existing file.
    editing: Option<usize>,
    name: TextField,
    description: TextField,
    /// Which field has the cursor: 0 name, 1 description.
    focus: usize,
    /// Shown under the fields (e.g. "A name is needed").
    error: Option<&'static str>,
}

#[derive(Debug, Clone)]
enum Mode {
    Browse,
    Form(Form),
    ConfirmDelete,
    Settings {
        index: usize,
        form: Box<SettingsForm>,
    },
}

/// The start screen.
#[derive(Debug, Clone)]
pub struct FilesScreen {
    entries: Vec<FileEntry>,
    selected: usize,
    mode: Mode,
    /// Note shown above the list (e.g. "2 unreadable files skipped").
    notice: Option<String>,
}

impl Default for FilesScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl FilesScreen {
    /// An empty list.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            selected: 0,
            mode: Mode::Browse,
            notice: None,
        }
    }

    /// Replace the list, keeping the selection on the file with
    /// `select_id` if given (else the first).
    pub fn set_entries(&mut self, entries: Vec<FileEntry>, select_id: Option<&str>) {
        self.selected = select_id
            .and_then(|id| entries.iter().position(|e| e.file.id == id))
            .unwrap_or(0);
        self.entries = entries;
    }

    /// The list.
    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }

    /// Note shown above the list.
    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    /// Note shown above the list.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Whether text is being typed (a form is open): keys like `q`, `o`
    /// or `?` are then text, not commands.
    pub fn is_typing(&self) -> bool {
        matches!(self.mode, Mode::Form(_) | Mode::Settings { .. })
    }

    /// Open the settings form for the file at `index`, with `profiles` to
    /// choose from and `info` (read-only lines: what is in use) under it.
    pub fn start_settings(
        &mut self,
        index: usize,
        profiles: Vec<ProfileChoice>,
        info: Vec<String>,
    ) {
        if let Some(entry) = self.entries.get(index) {
            self.selected = index;
            self.mode = Mode::Settings {
                index,
                form: Box::new(
                    SettingsForm::new(&entry.file.name, &entry.file.settings, profiles)
                        .with_info(info),
                ),
            };
        }
    }

    /// Pass the audio input's `level` and `noise` (dBFS) to the settings
    /// form's level meter, when it is open.
    pub fn set_input_meter(&mut self, level: Option<f32>, noise: Option<f32>) {
        if let Mode::Settings { form, .. } = &mut self.mode {
            form.set_input_meter(level, noise);
        }
    }

    /// Select the file with `id`, if listed.
    pub fn select_id(&mut self, id: &str) -> Option<usize> {
        let index = self.entries.iter().position(|e| e.file.id == id)?;
        self.selected = index;
        Some(index)
    }

    /// Whether a modal step (form or delete confirmation) is open.
    pub fn is_modal(&self) -> bool {
        !matches!(self.mode, Mode::Browse)
    }

    /// Open the empty form for a new file.
    pub fn start_new(&mut self) {
        self.mode = Mode::Form(Form {
            editing: None,
            name: TextField::new("", false),
            description: TextField::new("", true),
            focus: 0,
            error: None,
        });
    }

    /// Feed a key. Returns what the user asked for.
    pub fn handle_key(&mut self, key: KeyEvent) -> FilesAction {
        match &mut self.mode {
            Mode::Browse => self.handle_browse(key),
            Mode::Settings { index, form } => {
                let index = *index;
                match form.handle_key(key) {
                    None => FilesAction::None,
                    Some(Ok(settings)) => {
                        let renames = form.renames();
                        let deletions = form.deletions();
                        self.mode = Mode::Browse;
                        FilesAction::SaveSettings {
                            index,
                            settings,
                            renames,
                            deletions,
                        }
                    }
                    Some(Err(())) => {
                        self.mode = Mode::Browse;
                        FilesAction::SettingsCancelled
                    }
                }
            }
            Mode::ConfirmDelete => {
                self.mode = Mode::Browse;
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') if !self.entries.is_empty() => {
                        FilesAction::Delete(self.selected)
                    }
                    _ => FilesAction::None,
                }
            }
            Mode::Form(form) => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let save = (ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
                    || key.code == KeyCode::F(2);
                if save {
                    let name = form.name.text().trim().to_string();
                    if name.is_empty() {
                        form.error = Some("A name is needed");
                        form.focus = 0;
                        return FilesAction::None;
                    }
                    let description = form.description.text().trim_end().to_string();
                    let action = match form.editing {
                        Some(index) => FilesAction::Update {
                            index,
                            name,
                            description,
                        },
                        None => FilesAction::Create { name, description },
                    };
                    self.mode = Mode::Browse;
                    return action;
                }
                match key.code {
                    KeyCode::Esc => self.mode = Mode::Browse,
                    KeyCode::Tab | KeyCode::BackTab => form.focus = 1 - form.focus,
                    KeyCode::Enter if form.focus == 0 => form.focus = 1,
                    _ => {
                        form.error = None;
                        let field = if form.focus == 0 {
                            &mut form.name
                        } else {
                            &mut form.description
                        };
                        field.handle(&key);
                    }
                }
                FilesAction::None
            }
        }
    }

    fn handle_browse(&mut self, key: KeyEvent) -> FilesAction {
        let n = self.entries.len();
        match key.code {
            KeyCode::Up if n > 0 => self.selected = (self.selected + n - 1) % n,
            KeyCode::Down | KeyCode::Tab if n > 0 => self.selected = (self.selected + 1) % n,
            KeyCode::Enter if n > 0 => return FilesAction::Open(self.selected),
            KeyCode::Char('n') | KeyCode::Char('N') => self.start_new(),
            KeyCode::Char('e') | KeyCode::Char('E') if n > 0 => {
                let file = &self.entries[self.selected].file;
                self.mode = Mode::Form(Form {
                    editing: Some(self.selected),
                    name: TextField::new(&file.name, false),
                    description: TextField::new(&file.description, true),
                    focus: 0,
                    error: None,
                });
            }
            // O (Settings, as on every screen); S still works.
            KeyCode::Char('o') | KeyCode::Char('O') | KeyCode::Char('s') | KeyCode::Char('S')
                if n > 0 =>
            {
                return FilesAction::EditSettings(self.selected)
            }
            KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete if n > 0 => {
                self.mode = Mode::ConfirmDelete
            }
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => return FilesAction::Quit,
            _ => {}
        }
        FilesAction::None
    }
}

/// Short summary of a file's settings, one line.
pub fn settings_summary(file: &TuningFile) -> String {
    let s = &file.settings;
    let stretch = format!("{:?}", s.stretch).to_lowercase();
    let mut parts = vec![
        format!("A4 {} Hz", trim_number(s.a4)),
        format!("±{} c", trim_number(s.tolerance)),
        format!("max dev. {} c", trim_number(s.max_deviation)),
    ];
    match &s.target_curve {
        Some(curve) if curve.enabled => parts.push(format!(
            "targets: curve {} (overrides {})",
            curve.source_name(),
            stretch
        )),
        Some(curve) => parts.push(format!(
            "targets: {} (curve {} off)",
            stretch,
            curve.source_name()
        )),
        None => parts.push(format!("targets: {}", stretch)),
    }
    if s.profile.is_some() {
        parts.push("profile".to_string());
    }
    parts.join(" · ")
}

fn trim_number(x: f32) -> String {
    if (x - x.round()).abs() < 0.05 {
        format!("{:.0}", x)
    } else {
        format!("{:.1}", x)
    }
}

impl Widget for &FilesScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(" pianito - Tuning files ")
            .title_style(Theme::title());
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height < 6 || inner.width < 30 {
            buf.set_string(inner.x, inner.y, "Terminal too small", Theme::warning());
            return;
        }

        let [list_area, detail_area, help_area] = Layout::vertical([
            Constraint::Percentage(45),
            Constraint::Min(4),
            Constraint::Length(2),
        ])
        .areas(inner);

        // List
        let mut lines: Vec<Line> = Vec::new();
        if let Some(notice) = &self.notice {
            for part in notice.lines() {
                for row in wrap(part, list_area.width as usize) {
                    lines.push(Line::from(Span::styled(row, Theme::warning())));
                }
            }
        }
        if self.entries.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "  No tuning file yet. Press N to create one (name the piano, describe it).",
                Theme::muted(),
            )));
        }
        let visible = list_area.height as usize - lines.len().min(list_area.height as usize);
        let first = self.selected.saturating_sub(visible.saturating_sub(1));
        for (i, entry) in self.entries.iter().enumerate().skip(first).take(visible) {
            let selected = i == self.selected;
            let marker = if selected { "▶ " } else { "  " };
            let date = entry
                .file
                .modified_at
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M");
            let mut spans = vec![
                Span::styled(
                    format!("{}{}", marker, entry.file.name),
                    if selected {
                        Theme::selected().add_modifier(Modifier::BOLD)
                    } else {
                        Theme::accent()
                    },
                ),
                Span::styled(format!("   {}", date), Theme::muted()),
            ];
            if entry.unfinished.is_some() {
                spans.push(Span::styled("   unfinished tuning", Theme::warning()));
            }
            lines.push(Line::from(spans));
        }
        Paragraph::new(lines).render(list_area, buf);

        // Details of the selected file
        let detail_block = Block::default()
            .borders(Borders::TOP)
            .border_style(Theme::muted())
            .title(" Details ")
            .title_style(Theme::muted());
        let detail_inner = detail_block.inner(detail_area);
        detail_block.render(detail_area, buf);
        if let Some(entry) = self.entries.get(self.selected) {
            let mut detail: Vec<Line> = vec![Line::from(Span::styled(
                settings_summary(&entry.file),
                Theme::muted(),
            ))];
            if let Some(unfinished) = &entry.unfinished {
                detail.push(Line::from(Span::styled(
                    format!("Unfinished tuning: {}", unfinished),
                    Theme::warning(),
                )));
            }
            detail.push(Line::from(""));
            if entry.file.description.is_empty() {
                detail.push(Line::from(Span::styled("(no description)", Theme::muted())));
            }
            for l in entry.file.description.lines() {
                detail.push(Line::from(l.to_string()));
            }
            Paragraph::new(detail)
                .wrap(Wrap { trim: false })
                .render(detail_inner, buf);
        }

        Paragraph::new(Line::from(Span::styled(
            "[↑/↓] Select  [Enter] Open  [N] New  [E] Edit name  [D] Delete  [Q] Quit",
            Theme::muted(),
        )))
        .wrap(Wrap { trim: false })
        .alignment(ratatui::layout::Alignment::Center)
        .render(help_area, buf);

        match &self.mode {
            Mode::Browse => {}
            Mode::ConfirmDelete => {
                let name = self
                    .entries
                    .get(self.selected)
                    .map(|e| e.file.name.as_str())
                    .unwrap_or("");
                render_confirm(area, buf, name);
            }
            Mode::Form(form) => render_form(area, buf, form),
            Mode::Settings { form, .. } => form.as_ref().render(area, buf),
        }
    }
}

/// Word-wrap `text` to `width` columns (a word longer than a row is cut).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut row = String::new();
    for word in text.split_whitespace() {
        let len = row.chars().count();
        if len > 0 && len + 1 + word.chars().count() > width {
            rows.push(std::mem::take(&mut row));
        }
        if !row.is_empty() {
            row.push(' ');
        }
        row.push_str(word);
        while row.chars().count() > width {
            let head: String = row.chars().take(width).collect();
            row = row.chars().skip(width).collect();
            rows.push(head);
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

fn render_confirm(area: Rect, buf: &mut Buffer, name: &str) {
    let popup = centered(area, 64, 7);
    Clear.render(popup, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Theme::warning())
        .title(" Delete tuning file ")
        .title_style(Theme::warning());
    let inner = block.inner(popup);
    block.render(popup, buf);
    Paragraph::new(vec![
        Line::from(format!("Delete \"{}\"?", name)),
        Line::from(Span::styled(
            "Its profiles and tuning sessions are kept.",
            Theme::muted(),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "[Y] Delete   any other key: cancel",
            Theme::accent(),
        )),
    ])
    .wrap(Wrap { trim: false })
    .render(inner, buf);
}

/// Draw `field` in `area` with a visible cursor when focused.
fn render_field(field: &TextField, focused: bool, area: Rect, buf: &mut Buffer) {
    let (rows, (crow, ccol)) = field.rows(area.width as usize);
    // Scroll so the cursor row stays visible.
    let height = area.height as usize;
    let first = crow.saturating_sub(height.saturating_sub(1));
    for (i, row) in rows.iter().enumerate().skip(first).take(height) {
        buf.set_string(
            area.x,
            area.y + (i - first) as u16,
            row,
            ratatui::style::Style::default(),
        );
    }
    if focused && crow >= first && crow - first < height {
        let x = area.x + ccol as u16;
        let y = area.y + (crow - first) as u16;
        if x < area.x + area.width {
            let cell = &mut buf[(x, y)];
            if cell.symbol() == " " || cell.symbol().is_empty() {
                cell.set_symbol(" ");
            }
            cell.set_style(Theme::selected().add_modifier(Modifier::REVERSED));
        }
    }
}

fn render_form(area: Rect, buf: &mut Buffer, form: &Form) {
    let popup = centered(
        area,
        area.width.saturating_sub(4).min(90),
        area.height.saturating_sub(2),
    );
    Clear.render(popup, buf);
    let title = if form.editing.is_some() {
        " Edit tuning file "
    } else {
        " New tuning file "
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Theme::border())
        .title(title)
        .title_style(Theme::title());
    let inner = block.inner(popup);
    block.render(popup, buf);
    if inner.height < 8 {
        return;
    }
    let [name_area, desc_area, help_area] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(3),
    ])
    .areas(inner);

    let style = |focused: bool| {
        if focused {
            Theme::selected()
        } else {
            Theme::muted()
        }
    };
    let name_block = Block::default()
        .borders(Borders::ALL)
        .border_style(style(form.focus == 0))
        .title(" Name ");
    let name_inner = name_block.inner(name_area);
    name_block.render(name_area, buf);
    render_field(&form.name, form.focus == 0, name_inner, buf);

    let desc_block = Block::default()
        .borders(Borders::ALL)
        .border_style(style(form.focus == 1))
        .title(" Description (make, model, serial number, owner, type...) ");
    let desc_inner = desc_block.inner(desc_area);
    desc_block.render(desc_area, buf);
    render_field(&form.description, form.focus == 1, desc_inner, buf);

    let mut help = vec![Line::from(Span::styled(
        "[Tab] Switch field  [Enter] New line (in description)  [Ctrl+S] Save  [Esc] Cancel",
        Theme::muted(),
    ))];
    if let Some(error) = form.error {
        help.insert(0, Line::from(Span::styled(error, Theme::warning())));
    }
    Paragraph::new(help)
        .wrap(Wrap { trim: false })
        .render(help_area, buf);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::stretch::StretchMode;
    use crate::tuning::tuning_file::TuningSettings;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn type_text(screen: &mut FilesScreen, text: &str) {
        for c in text.chars() {
            let k = if c == '\n' {
                key(KeyCode::Enter)
            } else {
                key(KeyCode::Char(c))
            };
            screen.handle_key(k);
        }
    }

    fn entry(name: &str) -> FileEntry {
        FileEntry {
            file: TuningFile::new(
                name,
                "",
                TuningSettings {
                    a4: 440.0,
                    tolerance: 2.0,
                    max_deviation: 80.0,
                    raise_cap: crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS,
                    raise_wait_days: crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS,
                    touch_up: crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS,
                    stringing: Default::default(),
                    unison: Default::default(),
                    stretch: StretchMode::Register,
                    beep: false,
                    verify: false,
                    keep_recordings: false,
                    quick_mode: false,
                    target_curve: None,
                    profile: None,
                },
            ),
            unfinished: None,
        }
    }

    #[test]
    fn test_new_form_saves_name_and_multiline_description() {
        let mut screen = FilesScreen::new();
        screen.handle_key(key(KeyCode::Char('n')));
        assert!(screen.is_typing());
        type_text(&mut screen, "Étude salon");
        screen.handle_key(key(KeyCode::Tab));
        type_text(&mut screen, "Marque: X\nSérie: 1234\nq o ? s");
        let action = screen.handle_key(ctrl('s'));
        assert_eq!(
            action,
            FilesAction::Create {
                name: "Étude salon".into(),
                description: "Marque: X\nSérie: 1234\nq o ? s".into()
            }
        );
        assert!(!screen.is_typing());
    }

    #[test]
    fn test_enter_in_name_moves_to_description() {
        let mut screen = FilesScreen::new();
        screen.start_new();
        type_text(&mut screen, "A\nB");
        let action = screen.handle_key(KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE));
        assert_eq!(
            action,
            FilesAction::Create {
                name: "A".into(),
                description: "B".into()
            }
        );
    }

    #[test]
    fn test_empty_name_is_refused() {
        let mut screen = FilesScreen::new();
        screen.start_new();
        type_text(&mut screen, "   ");
        assert_eq!(screen.handle_key(ctrl('s')), FilesAction::None);
        assert!(screen.is_typing(), "form stays open");
    }

    #[test]
    fn test_esc_cancels_the_form() {
        let mut screen = FilesScreen::new();
        screen.start_new();
        type_text(&mut screen, "x");
        assert_eq!(screen.handle_key(key(KeyCode::Esc)), FilesAction::None);
        assert!(!screen.is_modal());
    }

    #[test]
    fn test_edit_prefills_and_updates() {
        let mut screen = FilesScreen::new();
        let mut e = entry("Old");
        e.file.description = "line 1".into();
        screen.set_entries(vec![e], None);
        screen.handle_key(key(KeyCode::Char('e')));
        screen.handle_key(key(KeyCode::Backspace));
        screen.handle_key(key(KeyCode::Backspace));
        screen.handle_key(key(KeyCode::Backspace));
        type_text(&mut screen, "New");
        screen.handle_key(key(KeyCode::Tab));
        type_text(&mut screen, "\nline 2");
        assert_eq!(
            screen.handle_key(ctrl('s')),
            FilesAction::Update {
                index: 0,
                name: "New".into(),
                description: "line 1\nline 2".into()
            }
        );
    }

    #[test]
    fn test_delete_needs_y() {
        let mut screen = FilesScreen::new();
        screen.set_entries(vec![entry("A"), entry("B")], None);
        screen.handle_key(key(KeyCode::Down));
        screen.handle_key(key(KeyCode::Char('d')));
        assert!(screen.is_modal());
        assert_eq!(
            screen.handle_key(key(KeyCode::Char('n'))),
            FilesAction::None
        );
        screen.handle_key(key(KeyCode::Char('d')));
        assert_eq!(
            screen.handle_key(key(KeyCode::Char('y'))),
            FilesAction::Delete(1)
        );
    }

    #[test]
    fn test_browse_keys() {
        let mut screen = FilesScreen::new();
        assert_eq!(
            screen.handle_key(key(KeyCode::Enter)),
            FilesAction::None,
            "empty list"
        );
        screen.set_entries(vec![entry("A"), entry("B")], None);
        screen.handle_key(key(KeyCode::Up));
        assert_eq!(screen.handle_key(key(KeyCode::Enter)), FilesAction::Open(1));
        assert_eq!(
            screen.handle_key(key(KeyCode::Char('q'))),
            FilesAction::Quit
        );
    }

    #[test]
    fn test_text_field_cursor_moves_and_edits() {
        let mut f = TextField::new("ab\ncdef", true);
        f.handle(&key(KeyCode::Up)); // from end of "cdef" (col 4) to end of "ab"
        f.handle(&key(KeyCode::Char('X')));
        assert_eq!(f.text(), "abX\ncdef");
        f.handle(&key(KeyCode::Down));
        f.handle(&key(KeyCode::Home));
        f.handle(&key(KeyCode::Delete));
        assert_eq!(f.text(), "abX\ndef");
        f.handle(&key(KeyCode::Backspace)); // joins the lines
        assert_eq!(f.text(), "abXdef");
        let mut single = TextField::new("x", false);
        single.handle(&key(KeyCode::Enter));
        assert_eq!(single.text(), "x", "no newline in a one-line field");
    }

    #[test]
    fn test_text_field_wraps_with_cursor() {
        let f = TextField::new("abcdef\ngh", true);
        let (rows, cursor) = f.rows(4);
        assert_eq!(rows, vec!["abcd", "ef", "gh"]);
        assert_eq!(cursor, (2, 2));
    }

    #[test]
    fn test_selection_follows_the_id() {
        let mut screen = FilesScreen::new();
        let a = entry("A");
        let b = entry("B");
        let id = b.file.id.clone();
        screen.set_entries(vec![a, b], Some(&id));
        assert_eq!(screen.handle_key(key(KeyCode::Enter)), FilesAction::Open(1));
    }

    #[test]
    fn test_renders_list_details_and_form() {
        let mut screen = FilesScreen::new();
        let mut e = entry("Étude salon");
        e.file.description = "Marque X\nSérie 1234".into();
        e.unfinished = Some("Concert, 12/88 done".into());
        screen.set_entries(vec![e], None);
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        (&screen).render(area, &mut buf);
        let text = to_text(&buf, area);
        for s in [
            "Étude salon",
            "Série 1234",
            "unfinished tuning",
            "targets: register",
            "[N] New",
        ] {
            assert!(text.contains(s), "{s} missing:\n{text}");
        }
        screen.start_new();
        let mut buf = Buffer::empty(area);
        (&screen).render(area, &mut buf);
        let text = to_text(&buf, area);
        assert!(
            text.contains("New tuning file") && text.contains("[Ctrl+S] Save"),
            "{text}"
        );
    }

    fn to_text(buf: &Buffer, area: Rect) -> String {
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
