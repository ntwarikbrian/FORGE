//! Model/provider setup popup shown in the FORGE TUI.
//!
//! Opened automatically when FORGE starts without a model or API key. The
//! first stage lists every provider (with its example model); rows are
//! mouse-clickable and keyboard navigable. Clicking an unconfigured provider
//! opens an inline API-key entry stage. Saving the key selects that provider's
//! example model and returns the user straight to the chat. Clicking a
//! configured provider opens its model list.

use ruse::prelude::*;

use super::theme;
use crate::config;
use crate::setup::PROVIDER_GUIDES;

const MAX_VISIBLE_ROWS: usize = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerStage {
    Providers,
    Models,
    ApiKey,
}

pub struct PickerModelRow {
    pub provider: String,
    pub model_id: String,
    pub configured: bool,
}

pub struct PickerProviderRow {
    pub provider: String,
    pub env_var: String,
    pub example_model: String,
    pub configured: bool,
}

#[derive(Debug)]
pub enum PickerAction {
    None,
    SelectModel {
        provider: String,
        model_id: String,
        notice: Option<String>,
    },
    Close,
}

pub struct ModelPicker {
    pub open: bool,
    pub required: bool,
    pub stage: PickerStage,
    pub rows: Vec<PickerModelRow>,
    pub providers: Vec<PickerProviderRow>,
    /// Selection index within the current stage's list.
    pub selected: usize,
    provider_filter: Option<String>,
    preferred_model: Option<String>,
    pub pending_model: Option<usize>,
    pub key_provider: Option<String>,
    pub key_env: String,
    pub key_input: String,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl ModelPicker {
    pub fn new() -> Self {
        Self {
            open: false,
            required: false,
            stage: PickerStage::Providers,
            rows: Vec::new(),
            providers: Vec::new(),
            selected: 0,
            provider_filter: None,
            preferred_model: None,
            pending_model: None,
            key_provider: None,
            key_env: String::new(),
            key_input: String::new(),
            error: None,
            notice: None,
        }
    }

    pub fn open(&mut self, required: bool, preselect_model: Option<&str>) {
        self.rows = Self::build_rows();
        self.providers = Self::build_providers(&self.rows);
        self.open = true;
        self.required = required;
        self.stage = PickerStage::Providers;
        self.provider_filter = None;
        self.preferred_model = preselect_model.map(|s| s.to_string());
        self.selected = preselect_model
            .and_then(|id| self.rows.iter().find(|r| r.model_id == id))
            .and_then(|row| {
                self.providers
                    .iter()
                    .position(|p| p.provider == row.provider)
            })
            .unwrap_or(0);
        self.pending_model = None;
        self.key_provider = None;
        self.key_env.clear();
        self.key_input.clear();
        self.error = None;
        self.notice = if required {
            Some("Select a provider to configure".to_string())
        } else {
            None
        };
    }

    pub fn close(&mut self) {
        self.open = false;
        self.stage = PickerStage::Providers;
        self.provider_filter = None;
        self.pending_model = None;
        self.key_provider = None;
        self.key_env.clear();
        self.key_input.clear();
        self.error = None;
    }

    fn build_rows() -> Vec<PickerModelRow> {
        ai::register_builtin_providers();

        // Provider order: the guided providers first (NVIDIA, OpenAI, ...),
        // then any extra providers present in the model registry.
        let mut providers: Vec<String> = PROVIDER_GUIDES
            .iter()
            .map(|g| g.id.to_string())
            .collect();
        let mut extra = ai::models::get_providers();
        extra.sort();
        for provider in extra {
            if !providers.iter().any(|p| p == &provider) {
                providers.push(provider);
            }
        }

        let mut rows = Vec::new();
        for provider in providers {
            let example = PROVIDER_GUIDES
                .iter()
                .find(|g| g.id == provider)
                .map(|g| g.example_model);
            let configured = config::provider_configured(&provider);

            let mut models = ai::models::get_models(&provider);
            models.sort_by(|a, b| a.id.cmp(&b.id));
            if let Some(example) = example {
                if let Some(pos) = models.iter().position(|m| m.id == example) {
                    let first = models.remove(pos);
                    models.insert(0, first);
                }
            }
            for model in models {
                rows.push(PickerModelRow {
                    provider: provider.clone(),
                    model_id: model.id.clone(),
                    configured,
                });
            }
        }
        rows
    }

    fn build_providers(rows: &[PickerModelRow]) -> Vec<PickerProviderRow> {
        let mut providers: Vec<PickerProviderRow> = Vec::new();
        for row in rows {
            if providers
                .last()
                .map(|p| p.provider == row.provider)
                .unwrap_or(false)
            {
                continue;
            }
            providers.push(PickerProviderRow {
                provider: row.provider.clone(),
                env_var: ai::providers::api_key_env_var(&row.provider).to_string(),
                example_model: row.model_id.clone(),
                configured: row.configured,
            });
        }
        providers
    }

    fn refresh_configured(&mut self) {
        for row in &mut self.rows {
            row.configured = config::provider_configured(&row.provider);
        }
        for prov in &mut self.providers {
            prov.configured = config::provider_configured(&prov.provider);
        }
    }

    fn provider_model_range(&self, provider: &str) -> (usize, usize) {
        let Some(start) = self.rows.iter().position(|r| r.provider == provider) else {
            return (0, 0);
        };
        let len = self.rows[start..]
            .iter()
            .take_while(|r| r.provider == provider)
            .count();
        (start, start + len)
    }

    fn list_len(&self) -> usize {
        match self.stage {
            PickerStage::Providers => self.providers.len(),
            PickerStage::Models => {
                let provider = self.provider_filter.as_deref().unwrap_or("");
                let (start, end) = self.provider_model_range(provider);
                end.saturating_sub(start)
            }
            PickerStage::ApiKey => 0,
        }
    }

    fn visible_rows(&self, height: usize) -> usize {
        let len = self.list_len().max(1);
        height
            .saturating_sub(9)
            .clamp(3, MAX_VISIBLE_ROWS)
            .min(len)
    }

    fn visible_range(&self, height: usize) -> (usize, usize) {
        let total = self.list_len();
        if total == 0 {
            return (0, 0);
        }
        let vr = self.visible_rows(height);
        let selected = self.selected.min(total - 1);
        let start = selected.saturating_sub(vr.saturating_sub(1));
        let end = (start + vr).min(total);
        (start, end)
    }

    pub(crate) fn modal_dims(&self, width: usize, height: usize) -> (u16, u16, u16, u16) {
        let avail_w = (width as u16).saturating_sub(4);
        let modal_w = if avail_w == 0 {
            (width as u16).max(1)
        } else {
            avail_w.min(82).max(avail_w.min(44))
        };
        let modal_h = match self.stage {
            PickerStage::Providers | PickerStage::Models => {
                let vr = self.visible_rows(height);
                (vr as u16).saturating_add(7)
            }
            PickerStage::ApiKey => 11,
        };
        let modal_h = modal_h.min((height as u16).max(1));
        let modal_x = (width as u16).saturating_sub(modal_w) / 2;
        let modal_y = (height as u16).saturating_sub(modal_h) / 2;
        (modal_x, modal_y, modal_w, modal_h)
    }

    fn enter_models(&mut self, provider: &str) {
        let (start, end) = self.provider_model_range(provider);
        if start == end {
            return;
        }
        let offset = self
            .preferred_model
            .as_deref()
            .and_then(|id| {
                self.rows[start..end]
                    .iter()
                    .position(|r| r.model_id == id)
            })
            .unwrap_or(0);
        self.provider_filter = Some(provider.to_string());
        self.selected = offset;
        self.stage = PickerStage::Models;
        self.notice = None;
        self.error = None;
    }

    fn enter_api_key(&mut self, provider: &str, row_idx: usize) {
        self.pending_model = Some(row_idx);
        self.key_provider = Some(provider.to_string());
        self.key_env = ai::providers::api_key_env_var(provider).to_string();
        self.key_input.clear();
        self.error = None;
        self.notice = None;
        self.stage = PickerStage::ApiKey;
    }

    fn return_to_providers(&mut self, provider: Option<&str>) {
        self.stage = PickerStage::Providers;
        self.provider_filter = None;
        self.pending_model = None;
        self.key_provider = None;
        self.key_env.clear();
        self.key_input.clear();
        self.error = None;
        if let Some(provider) = provider {
            self.selected = self
                .providers
                .iter()
                .position(|p| p.provider == provider)
                .unwrap_or(0);
        }
        self.notice = if self.required {
            Some("Select a provider to configure".to_string())
        } else {
            None
        };
    }

    pub fn handle_key(&mut self, key: &KeyEvent, height: usize) -> PickerAction {
        match self.stage {
            PickerStage::Providers | PickerStage::Models => {
                let total = self.list_len();
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if self.selected > 0 {
                            self.selected -= 1;
                        }
                        if !self.required_has_notice() {
                            self.notice = None;
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if total > 0 && self.selected + 1 < total {
                            self.selected += 1;
                        }
                        if !self.required_has_notice() {
                            self.notice = None;
                        }
                    }
                    KeyCode::PageUp => {
                        let vr = self.visible_rows(height);
                        self.selected = self.selected.saturating_sub(vr);
                    }
                    KeyCode::PageDown => {
                        let vr = self.visible_rows(height);
                        if total > 0 {
                            self.selected = (self.selected + vr).min(total - 1);
                        }
                    }
                    KeyCode::Home | KeyCode::Char('g') => self.selected = 0,
                    KeyCode::End | KeyCode::Char('G') => {
                        if total > 0 {
                            self.selected = total - 1;
                        }
                    }
                    KeyCode::Enter => return self.activate_selected(),
                    KeyCode::Left => {
                        if self.stage == PickerStage::Models {
                            let provider = self.provider_filter.clone();
                            self.return_to_providers(provider.as_deref());
                        }
                    }
                    KeyCode::Escape => match self.stage {
                        PickerStage::Providers => {
                            if self.required {
                                self.notice =
                                    Some("Select a provider to configure".to_string());
                            } else {
                                self.close();
                                return PickerAction::Close;
                            }
                        }
                        PickerStage::Models => {
                            let provider = self.provider_filter.clone();
                            self.return_to_providers(provider.as_deref());
                        }
                        PickerStage::ApiKey => {}
                    },
                    _ => {}
                }
                PickerAction::None
            }
            PickerStage::ApiKey => match key.code {
                KeyCode::Escape => {
                    let provider = self.key_provider.clone();
                    self.return_to_providers(provider.as_deref());
                    PickerAction::None
                }
                KeyCode::Enter => self.submit_key(),
                KeyCode::Backspace => {
                    self.key_input.pop();
                    self.error = None;
                    PickerAction::None
                }
                KeyCode::Char('u') if key.modifiers.contains(Modifiers::CTRL) => {
                    self.key_input.clear();
                    self.error = None;
                    PickerAction::None
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(Modifiers::CTRL)
                        && !key.modifiers.contains(Modifiers::ALT) =>
                {
                    if !c.is_control() {
                        self.key_input.push(c);
                        self.error = None;
                    }
                    PickerAction::None
                }
                _ => PickerAction::None,
            },
        }
    }

    fn required_has_notice(&self) -> bool {
        self.required && self.notice.is_some()
    }

    pub fn handle_paste(&mut self, text: &str) {
        if self.stage != PickerStage::ApiKey {
            return;
        }
        for c in text.chars() {
            if !c.is_control() && !c.is_whitespace() {
                self.key_input.push(c);
            }
        }
        self.error = None;
    }

    pub fn handle_wheel(&mut self, button: MouseButton) {
        if self.stage == PickerStage::ApiKey {
            return;
        }
        let total = self.list_len();
        match button {
            MouseButton::WheelUp if self.selected > 0 => self.selected -= 1,
            MouseButton::WheelDown if self.selected + 1 < total => self.selected += 1,
            _ => {}
        }
    }

    pub fn handle_click(&mut self, x: u16, y: u16, width: usize, height: usize) -> PickerAction {
        if !self.open || self.stage == PickerStage::ApiKey {
            return PickerAction::None;
        }
        let (mx, my, mw, mh) = self.modal_dims(width, height);
        let rect = Rect::new(mx, my, mw, mh);
        if !rect.contains(x, y) {
            return PickerAction::None;
        }
        let rows_y = my.saturating_add(4); // border top + title + subtitle + blank
        if y < rows_y {
            return PickerAction::None;
        }
        let display_idx = (y - rows_y) as usize;
        let (start, end) = self.visible_range(height);
        let list_idx = start + display_idx;
        if list_idx >= end {
            return PickerAction::None;
        }
        match self.stage {
            PickerStage::Providers => {
                self.selected = list_idx;
                self.activate_provider(list_idx)
            }
            PickerStage::Models => {
                let provider = self.provider_filter.clone().unwrap_or_default();
                let (ps, _) = self.provider_model_range(&provider);
                self.selected = list_idx;
                self.activate_model_row(ps + list_idx)
            }
            PickerStage::ApiKey => PickerAction::None,
        }
    }

    fn activate_selected(&mut self) -> PickerAction {
        match self.stage {
            PickerStage::Providers => {
                let idx = self.selected;
                self.activate_provider(idx)
            }
            PickerStage::Models => {
                let provider = self.provider_filter.clone().unwrap_or_default();
                let (start, end) = self.provider_model_range(&provider);
                let len = end.saturating_sub(start);
                if len == 0 {
                    return PickerAction::None;
                }
                let offset = self.selected.min(len - 1);
                self.activate_model_row(start + offset)
            }
            PickerStage::ApiKey => PickerAction::None,
        }
    }

    fn activate_provider(&mut self, idx: usize) -> PickerAction {
        self.refresh_configured();
        let Some(prov) = self.providers.get(idx) else {
            return PickerAction::None;
        };
        let provider = prov.provider.clone();
        let configured = prov.configured;
        if configured {
            self.enter_models(&provider);
        } else {
            let (start, end) = self.provider_model_range(&provider);
            if start < end {
                self.enter_api_key(&provider, start);
            }
        }
        PickerAction::None
    }

    fn activate_model_row(&mut self, row_idx: usize) -> PickerAction {
        self.refresh_configured();
        let Some(row) = self.rows.get(row_idx) else {
            return PickerAction::None;
        };
        let provider = row.provider.clone();
        let model_id = row.model_id.clone();
        let configured = row.configured;
        if configured {
            self.close();
            return PickerAction::SelectModel {
                provider,
                model_id,
                notice: None,
            };
        }
        self.enter_api_key(&provider, row_idx);
        PickerAction::None
    }

    fn submit_key(&mut self) -> PickerAction {
        let key = self.key_input.trim().to_string();
        if key.is_empty() {
            self.error = Some("API key cannot be empty".to_string());
            return PickerAction::None;
        }
        let Some(provider) = self.key_provider.clone() else {
            return PickerAction::None;
        };
        let Some(row_idx) = self.pending_model else {
            return PickerAction::None;
        };
        let Some((model_id, row_provider)) = self
            .rows
            .get(row_idx)
            .map(|r| (r.model_id.clone(), r.provider.clone()))
        else {
            return PickerAction::None;
        };

        let notice = match config::save_provider_api_key(&provider, &key) {
            Ok(()) => Some(format!(
                "API key saved for {} ({})",
                provider,
                ai::providers::api_key_env_var(&provider)
            )),
            Err(e) => Some(format!(
                "Key active for this session (could not save to ~/.forge/.env: {})",
                e
            )),
        };
        self.refresh_configured();
        self.close();
        PickerAction::SelectModel {
            provider: row_provider,
            model_id,
            notice,
        }
    }

    pub fn render(&self, width: usize, height: usize) -> Option<(Rect, String)> {
        if !self.open {
            return None;
        }
        let (mx, my, mw, mh) = self.modal_dims(width, height);
        let rect = Rect::new(mx, my, mw, mh);
        let inner_w = (mw as usize).saturating_sub(4).max(8);
        let body = match self.stage {
            PickerStage::Providers => self.render_providers(inner_w, height),
            PickerStage::Models => self.render_models(inner_w, height),
            PickerStage::ApiKey => self.render_api_key(inner_w),
        };
        let content = Style::new()
            .border(ROUNDED_BORDER, &[true])
            .border_foreground(Color::parse(theme::PRIMARY))
            .padding(&[0, 1])
            .width(mw)
            .render(&[&body]);
        Some((rect, content))
    }

    fn subtitle_line(&self, inner_w: usize, legend: &str) -> String {
        if let Some(err) = &self.error {
            Style::new()
                .foreground(Color::parse(theme::RED))
                .render(&[&fit_plain(err, inner_w)])
        } else if let Some(notice) = &self.notice {
            Style::new()
                .foreground(Color::parse(theme::YELLOW))
                .render(&[&fit_plain(notice, inner_w)])
        } else {
            theme::half_muted_style().render(&[&fit_plain(legend, inner_w)])
        }
    }

    fn render_providers(&self, inner_w: usize, height: usize) -> String {
        let mut lines: Vec<String> = Vec::new();
        let title = fit_plain("FORGE setup · choose a provider", inner_w);
        lines.push(Style::new().bold(true).render(&[&title]));
        lines.push(self.subtitle_line(
            inner_w,
            "✓ configured   ○ needs API key   click/Enter select",
        ));
        lines.push(" ".repeat(inner_w));

        let (start, end) = self.visible_range(height);
        let vr = self.visible_rows(height);
        for i in 0..vr {
            let idx = start + i;
            if idx < end {
                if let Some(prov) = self.providers.get(idx) {
                    let cursor = if idx == self.selected { '▸' } else { ' ' };
                    let status = if prov.configured { '✓' } else { '○' };
                    let status_text = if prov.configured {
                        "configured".to_string()
                    } else {
                        format!("needs {}", prov.env_var)
                    };
                    let raw = format!(
                        "{} {} {:<10} {:<21} {}",
                        cursor, status, prov.provider, status_text, prov.example_model
                    );
                    let fitted = fit_plain(&raw, inner_w);
                    let line = if idx == self.selected {
                        Style::new().reverse(true).render(&[&fitted])
                    } else if prov.configured {
                        theme::base_style().render(&[&fitted])
                    } else {
                        theme::half_muted_style().render(&[&fitted])
                    };
                    lines.push(line);
                    continue;
                }
            }
            lines.push(" ".repeat(inner_w));
        }

        lines.push(" ".repeat(inner_w));
        let footer = if self.required {
            "↑/↓ move · Enter/click select · Esc not allowed until configured"
        } else {
            "↑/↓ move · Enter/click select · Esc close"
        };
        lines.push(theme::half_muted_style().render(&[&fit_plain(footer, inner_w)]));
        lines.join("\n")
    }

    fn render_models(&self, inner_w: usize, height: usize) -> String {
        let provider = self.provider_filter.as_deref().unwrap_or("");
        let mut lines: Vec<String> = Vec::new();
        let title = fit_plain(&format!("FORGE setup · {} models", provider), inner_w);
        lines.push(Style::new().bold(true).render(&[&title]));
        lines.push(self.subtitle_line(
            inner_w,
            "✓ key configured   ○ needs API key   click/Enter select",
        ));
        lines.push(" ".repeat(inner_w));

        let (ps, pe) = self.provider_model_range(provider);
        let (start, end) = self.visible_range(height);
        let vr = self.visible_rows(height);
        for i in 0..vr {
            let list_idx = start + i;
            let global = ps + list_idx;
            if list_idx < end && global < pe {
                if let Some(row) = self.rows.get(global) {
                    let cursor = if list_idx == self.selected { '▸' } else { ' ' };
                    let status = if row.configured { '✓' } else { '○' };
                    let provider_col = format!("{:<10}", row.provider);
                    let raw = format!("{} {} {} {}", cursor, status, provider_col, row.model_id);
                    let fitted = fit_plain(&raw, inner_w);
                    let line = if list_idx == self.selected {
                        Style::new().reverse(true).render(&[&fitted])
                    } else if row.configured {
                        theme::base_style().render(&[&fitted])
                    } else {
                        theme::half_muted_style().render(&[&fitted])
                    };
                    lines.push(line);
                } else {
                    lines.push(" ".repeat(inner_w));
                }
            } else {
                lines.push(" ".repeat(inner_w));
            }
        }

        lines.push(" ".repeat(inner_w));
        lines.push(theme::half_muted_style().render(&[&fit_plain(
            "↑/↓ move · Enter/click select · Esc back",
            inner_w,
        )]));
        lines.join("\n")
    }

    fn render_api_key(&self, inner_w: usize) -> String {
        let provider = self.key_provider.as_deref().unwrap_or("provider");
        let mut lines: Vec<String> = Vec::new();
        lines.push(
            Style::new()
                .bold(true)
                .render(&[&fit_plain(
                    &format!("API key required · {}", provider),
                    inner_w,
                )]),
        );
        lines.push(" ".repeat(inner_w));
        lines.push(theme::base_style().render(&[&fit_plain(
            &format!("Enter {} for {}. Saved to ~/.forge/.env.", self.key_env, provider),
            inner_w,
        )]));
        let model_label = self
            .pending_model
            .and_then(|idx| self.rows.get(idx))
            .map(|r| r.model_id.as_str())
            .unwrap_or("");
        lines.push(theme::half_muted_style().render(&[&fit_plain(
            &format!("Model: {}", model_label),
            inner_w,
        )]));
        lines.push(" ".repeat(inner_w));

        let max_masked = inner_w.saturating_sub(3);
        let masked: String = "*".repeat(self.key_input.chars().count().min(max_masked));
        let cursor = Style::new().reverse(true).render(&[" "]);
        let mut input_line = String::from("> ");
        input_line.push_str(&masked);
        input_line.push_str(&cursor);
        let input_width = 2 + masked.chars().count() + 1;
        if input_width < inner_w {
            input_line.push_str(&" ".repeat(inner_w - input_width));
        }
        lines.push(input_line);

        let message = if let Some(err) = &self.error {
            Style::new()
                .foreground(Color::parse(theme::RED))
                .render(&[&fit_plain(err, inner_w)])
        } else if let Some(notice) = &self.notice {
            Style::new()
                .foreground(Color::parse(theme::YELLOW))
                .render(&[&fit_plain(notice, inner_w)])
        } else {
            " ".repeat(inner_w)
        };
        lines.push(message);
        lines.push(" ".repeat(inner_w));
        lines.push(theme::half_muted_style().render(&[&fit_plain(
            "Enter save & continue · Esc back",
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
    use crate::config::test_env::{Guard as EnvGuard, LOCK as ENV_LOCK};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: Modifiers::empty(),
            is_repeat: false,
        }
    }

    #[test]
    fn providers_stage_lists_all_providers_and_fits_modal_rect() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _env = EnvGuard::new();

        let mut picker = ModelPicker::new();
        picker.open(true, Some("qwen/qwen4-35b-a3b"));

        assert!(picker.open);
        assert_eq!(picker.stage, PickerStage::Providers);
        assert_eq!(picker.selected, 0);
        let ids: Vec<&str> = picker
            .providers
            .iter()
            .map(|p| p.provider.as_str())
            .collect();
        for provider in ["nvidia", "openai", "anthropic", "openrouter"] {
            assert!(ids.contains(&provider), "missing provider {provider}");
        }
        assert_eq!(picker.providers[0].provider, "nvidia");
        assert_eq!(picker.providers[0].example_model, "qwen/qwen4-35b-a3b");
        assert!(!picker.providers[0].configured);
        assert_eq!(picker.rows[0].model_id, "qwen/qwen4-35b-a3b");

        let (rect, content) = picker.render(80, 24).expect("popup should render");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(
            lines.len(),
            rect.height as usize,
            "rendered popup height must match click rect\n{content}"
        );
        let plain = strip_ansi(&content);
        for provider in ["nvidia", "openai", "anthropic", "openrouter"] {
            assert!(plain.contains(provider), "provider {provider} not visible:\n{plain}");
        }

        // Selecting an unconfigured provider switches to the API key stage,
        // which must also fit its modal rect.
        let _ = picker.handle_key(&key(KeyCode::Enter), 24);
        assert_eq!(picker.stage, PickerStage::ApiKey);
        let (rect, content) = picker.render(80, 24).expect("key popup should render");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(
            lines.len(),
            rect.height as usize,
            "rendered key popup height must match click rect\n{content}"
        );
    }

    #[test]
    fn clicking_unconfigured_provider_opens_inline_api_key_entry() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _env = EnvGuard::new();

        let mut picker = ModelPicker::new();
        picker.open(true, None);

        let (mx, my, _, _) = picker.modal_dims(80, 24);
        let target_idx = 2usize;
        let expected = picker.providers[target_idx].provider.clone();
        let expected_model = picker.providers[target_idx].example_model.clone();

        // Row 0 is at modal top + 4 (border, title, subtitle, blank).
        let action = picker.handle_click(mx + 4, my + 4 + target_idx as u16, 80, 24);
        assert!(matches!(action, PickerAction::None));
        assert_eq!(picker.stage, PickerStage::ApiKey);
        assert_eq!(picker.key_provider.as_deref(), Some(expected.as_str()));
        assert_eq!(
            picker.key_env,
            ai::providers::api_key_env_var(&expected)
        );
        assert_eq!(
            picker
                .pending_model
                .and_then(|i| picker.rows.get(i))
                .map(|r| r.model_id.as_str()),
            Some(expected_model.as_str())
        );
    }

    #[test]
    fn clicking_configured_provider_opens_models_then_model_selects() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _env = EnvGuard::new();
        std::env::set_var("NVIDIA_API_KEY", "nvapi-configured-key");

        let mut picker = ModelPicker::new();
        picker.open(false, None);
        let nvidia_idx = picker
            .providers
            .iter()
            .position(|p| p.provider == "nvidia")
            .expect("nvidia provider");
        assert!(picker.providers[nvidia_idx].configured);

        let (mx, my, _, _) = picker.modal_dims(80, 24);
        let action = picker.handle_click(mx + 4, my + 4 + nvidia_idx as u16, 80, 24);
        assert!(matches!(action, PickerAction::None));
        assert_eq!(picker.stage, PickerStage::Models);
        assert_eq!(picker.provider_filter.as_deref(), Some("nvidia"));
        assert!(picker.selected < picker.list_len());

        // Pick the last nvidia model and click its row in the Models stage.
        let last = picker.list_len() - 1;
        picker.selected = last;
        let (start, _) = picker.visible_range(24);
        let display_row = last - start;
        let expected_idx = picker.provider_model_range("nvidia").0 + last;
        let expected = picker.rows[expected_idx].model_id.clone();
        let (mx, my, _, _) = picker.modal_dims(80, 24);
        let action = picker.handle_click(mx + 4, my + 4 + display_row as u16, 80, 24);
        match action {
            PickerAction::SelectModel { model_id, .. } => assert_eq!(model_id, expected),
            _ => panic!("expected SelectModel action"),
        }
        assert!(!picker.open);
    }

    #[test]
    fn entering_api_key_saves_it_and_returns_provider_example_model() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = EnvGuard::new();

        let env_var = "NVIDIA_API_KEY";
        let mut picker = ModelPicker::new();
        picker.open(true, None);
        assert!(!picker.providers[0].configured);
        let expected_model = picker.providers[0].example_model.clone();

        assert!(matches!(
            picker.handle_key(&key(KeyCode::Enter), 24),
            PickerAction::None
        ));
        assert_eq!(picker.stage, PickerStage::ApiKey);

        for ch in "nvapi-test-key-123".chars() {
            let _ = picker.handle_key(&key(KeyCode::Char(ch)), 24);
        }
        let action = picker.handle_key(&key(KeyCode::Enter), 24);
        match action {
            PickerAction::SelectModel {
                provider,
                model_id,
                notice,
            } => {
                assert_eq!(provider, "nvidia");
                assert_eq!(model_id, expected_model);
                assert!(notice.is_some());
            }
            _ => panic!("expected SelectModel after entering key"),
        }
        assert!(!picker.open);
        assert_eq!(
            std::env::var(env_var).unwrap(),
            "nvapi-test-key-123",
            "key should be active for this session"
        );
        let env_file = env.home().join(".forge").join(".env");
        let saved = std::fs::read_to_string(&env_file).expect("saved env file");
        assert!(saved.contains("NVIDIA_API_KEY=nvapi-test-key-123"));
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
