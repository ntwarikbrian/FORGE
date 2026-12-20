//! Slash-command menu navigator shown above the prompt.
//!
//! The menu opens only when the editor content starts with `/` (a slash typed
//! at the very beginning of the prompt, never mid-prompt) and contains no
//! whitespace yet. As the user keeps typing, the list filters to the matching
//! commands. Arrow keys move the highlight, Enter runs the highlighted command
//! (or completes commands that take arguments into the editor), Tab completes,
//! Esc dismisses, and rows are mouse-clickable.

use ruse::prelude::*;

use super::theme;

const MAX_VISIBLE_ROWS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashMenuItem {
    pub command: String,
    pub description: String,
    /// Commands that accept arguments are completed into the editor (with a
    /// trailing space) instead of running immediately.
    pub takes_args: bool,
}

impl SlashMenuItem {
    pub fn new(
        command: impl Into<String>,
        description: impl Into<String>,
        takes_args: bool,
    ) -> Self {
        Self {
            command: command.into(),
            description: description.into(),
            takes_args,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashMenuAction {
    /// The menu does not handle this input — let it reach the editor.
    Pass,
    /// Consumed by the menu with nothing else to do.
    None,
    /// Dismissed without changing the editor content.
    Close,
    /// Replace the editor content with this text (e.g. `/thinking `).
    Complete(String),
    /// Execute this command string.
    Run(String),
}

pub struct SlashMenu {
    pub open: bool,
    pub selected: usize,
    items: Vec<SlashMenuItem>,
    filtered: Vec<usize>,
    filter: String,
}

impl Default for SlashMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl SlashMenu {
    pub fn new() -> Self {
        Self {
            open: false,
            selected: 0,
            items: Vec::new(),
            filtered: Vec::new(),
            filter: String::new(),
        }
    }

    pub fn set_items(&mut self, items: Vec<SlashMenuItem>) {
        self.items = items;
        if self.open {
            self.refilter(None);
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.selected = 0;
        self.filtered.clear();
        self.filter.clear();
    }

    #[cfg(test)]
    pub fn filtered_items(&self) -> impl Iterator<Item = &SlashMenuItem> {
        self.filtered.iter().map(|&i| &self.items[i])
    }

    pub fn selected_item(&self) -> Option<&SlashMenuItem> {
        self.filtered.get(self.selected).map(|&i| &self.items[i])
    }

    /// Synchronize the menu with the current editor value.
    ///
    /// Opens only when `value` begins with `/` and has no whitespace yet; any
    /// other value (plain text, a slash mid-prompt, or command arguments after
    /// a space) keeps the menu closed. Returns whether the menu is open.
    pub fn sync(&mut self, value: &str) -> bool {
        if !value.starts_with('/') || value.chars().any(char::is_whitespace) {
            self.close();
            return false;
        }
        let previous = if self.open {
            self.selected_item().map(|i| i.command.clone())
        } else {
            None
        };
        self.open = true;
        self.filter = value.to_lowercase();
        self.refilter(previous.as_deref());
        true
    }

    fn refilter(&mut self, keep: Option<&str>) {
        let needle = self.filter.as_str();
        self.filtered = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.command.to_lowercase().starts_with(needle))
            .map(|(i, _)| i)
            .collect();
        let kept = keep.and_then(|cmd| {
            self.filtered
                .iter()
                .position(|&i| self.items[i].command == cmd)
        });
        self.selected = kept.unwrap_or(0);
    }

    fn visible_rows(&self) -> usize {
        self.filtered.len().clamp(1, MAX_VISIBLE_ROWS)
    }

    fn visible_start(&self) -> usize {
        let vr = self.visible_rows();
        let max_start = self.filtered.len().saturating_sub(vr);
        self.selected
            .saturating_sub(vr.saturating_sub(1))
            .min(max_start)
    }

    fn move_selection(&mut self, delta: isize) {
        if self.filtered.is_empty() {
            self.selected = 0;
            return;
        }
        let last = self.filtered.len() - 1;
        let next = self.selected as isize + delta;
        self.selected = next.clamp(0, last as isize) as usize;
    }

    fn activate_selected(&mut self) -> SlashMenuAction {
        match self.selected_item() {
            Some(item) if item.takes_args => {
                SlashMenuAction::Complete(format!("{} ", item.command))
            }
            Some(item) => SlashMenuAction::Run(item.command.clone()),
            None => SlashMenuAction::None,
        }
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> SlashMenuAction {
        if !self.open {
            return SlashMenuAction::Pass;
        }
        match key.code {
            KeyCode::Up => {
                self.move_selection(-1);
                SlashMenuAction::None
            }
            KeyCode::Down => {
                self.move_selection(1);
                SlashMenuAction::None
            }
            KeyCode::PageUp => {
                self.move_selection(-(MAX_VISIBLE_ROWS as isize));
                SlashMenuAction::None
            }
            KeyCode::PageDown => {
                self.move_selection(MAX_VISIBLE_ROWS as isize);
                SlashMenuAction::None
            }
            KeyCode::Enter
                if !key.modifiers.contains(Modifiers::SHIFT)
                    && !key.modifiers.contains(Modifiers::ALT) =>
            {
                self.activate_selected()
            }
            KeyCode::Tab => match self.selected_item() {
                Some(item) => SlashMenuAction::Complete(format!("{} ", item.command)),
                None => SlashMenuAction::None,
            },
            KeyCode::Escape => SlashMenuAction::Close,
            // Typing, backspace, cursor movement, etc. belong to the editor;
            // the menu re-filters from the editor value after the scene update.
            _ => SlashMenuAction::Pass,
        }
    }

    pub fn handle_wheel(&mut self, button: MouseButton) {
        match button {
            MouseButton::WheelUp => self.move_selection(-1),
            MouseButton::WheelDown => self.move_selection(1),
            _ => {}
        }
    }

    pub fn handle_click(
        &mut self,
        x: u16,
        y: u16,
        width: usize,
        height: usize,
        editor_top: usize,
    ) -> SlashMenuAction {
        if !self.open {
            return SlashMenuAction::Pass;
        }
        let (mx, my, mw, mh) = self.modal_dims(width, height, editor_top);
        let rect = Rect::new(mx, my, mw, mh);
        if !rect.contains(x, y) {
            return SlashMenuAction::Pass;
        }
        let rows_y = my.saturating_add(2); // border top + title row
        if y < rows_y {
            return SlashMenuAction::None;
        }
        let display = (y - rows_y) as usize;
        let list_idx = self.visible_start() + display;
        if list_idx >= self.filtered.len() {
            return SlashMenuAction::None;
        }
        self.selected = list_idx;
        self.activate_selected()
    }

    pub(crate) fn modal_dims(
        &self,
        width: usize,
        height: usize,
        editor_top: usize,
    ) -> (u16, u16, u16, u16) {
        let avail_w = (width as u16).saturating_sub(4);
        let modal_w = if avail_w == 0 {
            (width as u16).max(1)
        } else {
            avail_w.min(72).max(avail_w.min(44))
        };
        let rows = self.visible_rows() as u16;
        let modal_h = rows.saturating_add(4).min((height as u16).max(1));
        let modal_x = 2u16.min((width as u16).saturating_sub(modal_w));
        let modal_y = (editor_top as u16).saturating_sub(modal_h);
        (modal_x, modal_y, modal_w, modal_h)
    }

    pub fn render(&self, width: usize, height: usize, editor_top: usize) -> Option<(Rect, String)> {
        if !self.open {
            return None;
        }
        let (mx, my, mw, mh) = self.modal_dims(width, height, editor_top);
        let rect = Rect::new(mx, my, mw, mh);
        let inner_w = (mw as usize).saturating_sub(4).max(8);
        let body = self.render_body(inner_w);
        let content = Style::new()
            .border(ROUNDED_BORDER, &[true])
            .border_foreground(Color::parse(theme::PRIMARY))
            .padding(&[0, 1])
            .width(mw)
            .render(&[&body]);
        Some((rect, content))
    }

    fn render_body(&self, inner_w: usize) -> String {
        let mut lines: Vec<String> = Vec::new();
        let title = fit_plain("Slash commands", inner_w);
        lines.push(Style::new().bold(true).render(&[&title]));

        let vr = self.visible_rows();
        let start = self.visible_start();
        let cmd_col = self
            .items
            .iter()
            .map(|i| i.command.chars().count())
            .max()
            .unwrap_or(10)
            .clamp(10, 22);

        if self.filtered.is_empty() {
            lines.push(
                theme::half_muted_style().render(&[&fit_plain("No matching commands", inner_w)]),
            );
        } else {
            for row in 0..vr {
                let list_idx = start + row;
                match self.filtered.get(list_idx) {
                    Some(&item_idx) => {
                        let item = &self.items[item_idx];
                        let cursor = if list_idx == self.selected {
                            '▸'
                        } else {
                            ' '
                        };
                        let raw = format!(
                            "{} {:<width$}  {}",
                            cursor,
                            item.command,
                            item.description,
                            width = cmd_col
                        );
                        let fitted = fit_plain(&raw, inner_w);
                        let line = if list_idx == self.selected {
                            Style::new().reverse(true).render(&[&fitted])
                        } else {
                            theme::base_style().render(&[&fitted])
                        };
                        lines.push(line);
                    }
                    None => lines.push(" ".repeat(inner_w)),
                }
            }
        }

        lines.push(theme::half_muted_style().render(&[&fit_plain(
            "↑/↓ move · enter run · tab complete · esc close",
            inner_w,
        )]));
        lines.join("\n")
    }
}

fn fit_plain(s: &str, width: usize) -> String {
    let mut out: String = s.chars().take(width).collect();
    let len = out.chars().count();
    if len < width {
        out.push_str(&" ".repeat(width - len));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: Modifiers::empty(),
            is_repeat: false,
        }
    }

    fn sample_items() -> Vec<SlashMenuItem> {
        vec![
            SlashMenuItem::new("/model", "Switch model (opens the model picker)", false),
            SlashMenuItem::new("/new", "Start a new session", false),
            SlashMenuItem::new("/connect", "Show the connected provider", false),
            SlashMenuItem::new("/thinking", "Set thinking level", true),
            SlashMenuItem::new("/help", "Show commands", false),
        ]
    }

    fn open_menu() -> SlashMenu {
        let mut menu = SlashMenu::new();
        menu.set_items(sample_items());
        assert!(menu.sync("/"));
        menu
    }

    #[test]
    fn opens_only_when_prompt_starts_with_slash_and_has_no_whitespace() {
        let mut menu = SlashMenu::new();
        menu.set_items(sample_items());

        // Mid-prompt slashes and plain text never open the menu.
        assert!(!menu.sync(""));
        assert!(!menu.sync("hello"));
        assert!(!menu.sync("hello /"));
        assert!(!menu.sync("hello /mod"));
        assert!(!menu.sync("\n/"));
        assert!(!menu.open);

        // A leading slash opens it with every command listed.
        assert!(menu.sync("/"));
        assert!(menu.open);
        assert_eq!(menu.filtered_items().count(), 5);
        assert_eq!(menu.selected, 0);

        // Typing filters (case-insensitively).
        assert!(menu.sync("/mo"));
        let commands: Vec<&str> = menu.filtered_items().map(|i| i.command.as_str()).collect();
        assert_eq!(commands, vec!["/model"]);
        assert!(menu.sync("/MO"));
        assert_eq!(
            menu.selected_item().map(|i| i.command.as_str()),
            Some("/model")
        );

        // Whitespace starts command arguments and closes the menu.
        assert!(!menu.sync("/thinking off"));
        assert!(!menu.open);
        assert!(!menu.sync("/model "));
        assert!(!menu.open);

        // Back to an empty prompt closes it too.
        assert!(menu.sync("/"));
        assert!(!menu.sync(""));
        assert!(!menu.open);
    }

    #[test]
    fn filtering_preserves_selection_when_possible_and_recovers() {
        let mut menu = open_menu();
        assert!(menu.sync("/c"));
        assert_eq!(
            menu.selected_item().map(|i| i.command.as_str()),
            Some("/connect")
        );
        // Selection resets to the first match when the previous one drops out.
        assert!(menu.sync("/m"));
        assert_eq!(
            menu.selected_item().map(|i| i.command.as_str()),
            Some("/model")
        );
        // No matches keeps the menu open but empty.
        assert!(menu.sync("/zzz"));
        assert!(menu.open);
        assert_eq!(menu.filtered_items().count(), 0);
        assert!(menu.selected_item().is_none());
        assert_eq!(menu.handle_key(&key(KeyCode::Enter)), SlashMenuAction::None);
        assert!(menu.open);
        // Removing characters brings matches back.
        assert!(menu.sync("/c"));
        assert_eq!(
            menu.selected_item().map(|i| i.command.as_str()),
            Some("/connect")
        );
    }

    #[test]
    fn arrows_enter_tab_and_escape_actions() {
        let mut menu = open_menu();

        // Arrow keys move the highlight and are consumed.
        assert_eq!(menu.handle_key(&key(KeyCode::Down)), SlashMenuAction::None);
        assert_eq!(menu.selected, 1);
        assert_eq!(menu.handle_key(&key(KeyCode::Up)), SlashMenuAction::None);
        assert_eq!(menu.selected, 0);
        // Clamped at the ends.
        assert_eq!(menu.handle_key(&key(KeyCode::Up)), SlashMenuAction::None);
        assert_eq!(menu.selected, 0);

        // Enter runs immediate commands.
        assert_eq!(
            menu.handle_key(&key(KeyCode::Enter)),
            SlashMenuAction::Run("/model".into())
        );

        // Selecting a command that takes arguments completes it instead.
        for _ in 0..3 {
            menu.handle_key(&key(KeyCode::Down));
        }
        assert_eq!(
            menu.selected_item().map(|i| i.command.as_str()),
            Some("/thinking")
        );
        assert_eq!(
            menu.handle_key(&key(KeyCode::Enter)),
            SlashMenuAction::Complete("/thinking ".into())
        );

        // Tab always completes the highlighted command with a trailing space.
        assert_eq!(
            menu.handle_key(&key(KeyCode::Tab)),
            SlashMenuAction::Complete("/thinking ".into())
        );

        // Esc closes without consuming editor content.
        assert_eq!(
            menu.handle_key(&key(KeyCode::Escape)),
            SlashMenuAction::Close
        );

        // Character keys, backspace and shift+enter pass through to the editor.
        for code in [
            KeyCode::Char('m'),
            KeyCode::Backspace,
            KeyCode::Left,
            KeyCode::Right,
        ] {
            assert_eq!(menu.handle_key(&key(code)), SlashMenuAction::Pass);
        }
        let shift_enter = KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::SHIFT,
            is_repeat: false,
        };
        assert_eq!(menu.handle_key(&shift_enter), SlashMenuAction::Pass);
    }

    #[test]
    fn wheel_moves_selection_and_click_activates_row() {
        let mut menu = open_menu();
        let editor_top = 17;
        let (mx, my, mw, mh) = menu.modal_dims(80, 24, editor_top);
        assert!(mw > 0 && mh > 0);
        assert!(my + mh <= editor_top as u16, "menu sits above the editor");

        // Clicking outside returns Pass so the click falls through.
        assert_eq!(
            menu.handle_click(0, 0, 80, 24, editor_top),
            SlashMenuAction::Pass
        );

        // Row 1 is `/new`; rows start at modal top + 2 (border + title).
        let action = menu.handle_click(mx + 4, my + 3, 80, 24, editor_top);
        assert_eq!(action, SlashMenuAction::Run("/new".into()));
        assert_eq!(menu.selected, 1);

        // Clicking row 3 selects `/thinking` and completes it.
        let action = menu.handle_click(mx + 4, my + 5, 80, 24, editor_top);
        assert_eq!(action, SlashMenuAction::Complete("/thinking ".into()));

        // Footer / below-rows clicks are swallowed without activating.
        assert_eq!(
            menu.handle_click(mx + 4, my + 2 + 5, 80, 24, editor_top),
            SlashMenuAction::None
        );
        assert_eq!(
            menu.handle_click(mx + 4, my + 1, 80, 24, editor_top),
            SlashMenuAction::None
        );

        // Wheel scrolls the selection within bounds.
        menu.handle_wheel(MouseButton::WheelUp);
        assert_eq!(menu.selected, 2);
        menu.handle_wheel(MouseButton::WheelDown);
        assert_eq!(menu.selected, 3);
    }

    #[test]
    fn render_fits_modal_rect_and_scrolls_to_selection() {
        let mut menu = SlashMenu::new();
        let items: Vec<SlashMenuItem> = (0..25)
            .map(|i| SlashMenuItem::new(format!("/cmd{:02}", i), format!("Command {}", i), false))
            .collect();
        menu.set_items(items);
        assert!(menu.sync("/"));

        let (rect, content) = menu.render(80, 24, 17).expect("menu should render");
        assert_eq!(
            content.lines().count(),
            rect.height as usize,
            "rendered menu height must match click rect\n{content}"
        );
        assert!(rect.y + rect.height <= 17);
        let plain = strip_ansi(&content);
        assert!(plain.contains("Slash commands"), "{plain}");
        assert!(plain.contains("/cmd00"), "{plain}");
        assert!(plain.contains("/cmd09"), "{plain}");

        // Moving past the visible window scrolls so the selection stays shown.
        for _ in 0..19 {
            menu.handle_key(&key(KeyCode::Down));
        }
        assert_eq!(menu.selected, 19);
        let (rect, content) = menu.render(80, 24, 17).expect("menu should render");
        assert_eq!(content.lines().count(), rect.height as usize);
        let plain = strip_ansi(&content);
        assert!(plain.contains("▸ /cmd19"), "{plain}");
        assert!(!plain.contains("/cmd00"), "{plain}");

        // Empty filter result renders a hint line and still fits the rect.
        assert!(menu.sync("/zzz"));
        let (rect, content) = menu.render(80, 24, 17).expect("menu should render");
        assert_eq!(content.lines().count(), rect.height as usize);
        assert!(strip_ansi(&content).contains("No matching commands"));
    }

    fn strip_ansi(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                match chars.peek() {
                    Some('[') => {
                        chars.next();
                        while let Some(&n) = chars.peek() {
                            chars.next();
                            if ('@'..='~').contains(&n) {
                                break;
                            }
                        }
                    }
                    Some(_) => {
                        chars.next();
                    }
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        out
    }
}
