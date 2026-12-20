use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent::types::{AgentEvent, AgentMessage, ThinkingLevel};
use agent::Agent;
use ai::types::AssistantMessageEvent;
use ruse::prelude::*;

use super::anim::GradientSpinner;
use super::chat::tools::{extract_tool_body, extract_tool_detail};
use super::chat::{AssistantMessage, ChatMessage, ToolCallMessage, ToolStatus, UserMessage};
use super::layout;
use super::model_picker::{ModelPicker, PickerAction};
use super::msg::ForgeMsg;
use super::panes::{
    ChatAction, ChatPane, EditorPane, SidebarAction, SidebarData, SidebarPane, SidebarThreadData,
    ThreadModalPane,
};
use super::sidebar::SidebarThreadStatus;
use super::slash_menu::{SlashMenu, SlashMenuAction, SlashMenuItem};
use super::status::{self, FocusHint};
use super::theme;
use crate::permissions::{PermissionService, PromptResult};
use crate::session::{SessionFile, SessionManager};
use crate::skills::{self, Skill};

// ---------------------------------------------------------------------------
// Streaming state
// ---------------------------------------------------------------------------

struct StreamingState {
    assistant_buf: String,
    thinking_buf: String,
    assistant_msg_idx: usize,
}

// ---------------------------------------------------------------------------
// Thread entries
// ---------------------------------------------------------------------------

struct ThreadEntry {
    thread_id: String,
    alias: String,
    task: String,
    model: String,
    status: ThreadEntryStatus,
}

#[derive(Clone, Copy, PartialEq)]
enum ThreadEntryStatus {
    Running,
    Completed,
    Failed,
}

impl ThreadEntryStatus {
    fn to_sidebar_status(self) -> SidebarThreadStatus {
        match self {
            Self::Running => SidebarThreadStatus::Running,
            Self::Completed => SidebarThreadStatus::Completed,
            Self::Failed => SidebarThreadStatus::Failed,
        }
    }
}

// ---------------------------------------------------------------------------
// Pending permission
// ---------------------------------------------------------------------------

struct PendingPermission {
    tool_name: String,
    description: String,
    resp_tx: std::sync::mpsc::Sender<PromptResult>,
}

/// Reduce a provider error to a single short line for the chat view. Raw
/// provider bodies (HTTP status + JSON) are noisy; keep the first meaningful
/// sentence and drop the rest.
fn concise_error(msg: &str) -> String {
    let first_line = msg.lines().next().unwrap_or(msg).trim();
    let first_line = if first_line.is_empty() {
        msg.trim()
    } else {
        first_line
    };
    // Prefer a human sentence over a raw JSON/HTTP dump when one is present.
    let lowered = first_line.to_ascii_lowercase();
    if lowered.contains("degraded function cannot be invoked")
        || lowered.contains("function cannot be invoked")
    {
        return "provider model unavailable".to_string();
    }
    first_line.chars().take(120).collect()
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

pub struct ForgeConfig {
    pub model_id: String,
    pub context_window: u64,
    /// Active session file, shared with the TUI persistence bridge so that
    /// `/new` can redirect where subsequent messages are saved.
    pub session_slot: Arc<Mutex<Option<Arc<SessionFile>>>>,
    pub session_manager: SessionManager,
    pub skills: Vec<Skill>,
    pub permission_service: Arc<PermissionService>,
    pub initial_messages: Vec<AgentMessage>,
    pub needs_setup: bool,
}

// ---------------------------------------------------------------------------
// ForgeModel
// ---------------------------------------------------------------------------

pub struct ForgeModel {
    // Scene compositor — manages chat, sidebar, editor, and thread modal panes
    scene: Scene,

    // Dimensions
    width: usize,
    height: usize,
    is_compact: bool,

    // Chat data (canonical source — pushed to ChatPane after mutations)
    messages: Vec<ChatMessage>,
    streaming: Option<StreamingState>,

    // Agent
    agent: Arc<Agent>,

    // Metrics
    model_id: String,
    context_window: u64,
    tokens_in: u64,
    tokens_out: u64,
    total_cost: f64,
    thinking_level: ThinkingLevel,
    active_tools: Vec<String>,

    // Todos
    todos: Vec<crate::tools::TodoItem>,

    // Environment
    cwd: String,

    // Permissions
    permission_service: Arc<PermissionService>,
    perm_queue: std::collections::VecDeque<PendingPermission>,

    // Session
    session_manager: SessionManager,
    session_slot: Arc<Mutex<Option<Arc<SessionFile>>>>,
    /// Whether sessions are persisted (`--no-session` disables creation).
    session_persist: bool,

    // Skills + state
    skills: Vec<Skill>,
    is_busy: bool,
    ctrl_c_count: u8,
    #[allow(dead_code)]
    active_thread_count: usize,
    debug: bool,
    warning: Option<String>,

    // Deferred init: messages to rebuild chat from on first frame
    initial_messages: Vec<AgentMessage>,

    // Thread data
    thread_entries: Vec<ThreadEntry>,
    thread_messages: HashMap<String, Vec<ChatMessage>>,
    thread_streaming: HashMap<String, StreamingState>,

    // Model/provider picker popup
    picker: ModelPicker,

    // Slash-command menu navigator (opens when the prompt starts with `/`)
    slash_menu: SlashMenu,
}

impl ForgeModel {
    pub fn new(agent: Arc<Agent>, config: ForgeConfig) -> Self {
        let mut scene = Scene::new();

        // Chat pane (z=0, visible)
        scene.add(
            "chat",
            ChatPane::new(80, 20),
            PaneLayout::new(Rect::new(0, 0, 80, 20), 0),
        );

        // Sidebar pane (z=0, visible when not compact)
        scene.add(
            "sidebar",
            SidebarPane::new(30, 20),
            PaneLayout::new(Rect::new(50, 0, 30, 20), 0),
        );

        // Editor pane (invisible — rendered manually in view_chat)
        scene.add(
            "editor",
            EditorPane::new(),
            PaneLayout {
                rect: Rect::new(0, 20, 80, 1),
                z: 0,
                visible: false,
            },
        );

        let mut picker = ModelPicker::new();
        if config.needs_setup {
            picker.open(true, Some(&config.model_id));
        }
        let session_persist = config.session_slot.lock().is_ok_and(|slot| slot.is_some());

        Self {
            scene,
            width: 80,
            height: 24,
            is_compact: false,
            messages: Vec::new(),
            streaming: None,
            agent,
            model_id: config.model_id,
            context_window: config.context_window,
            tokens_in: 0,
            tokens_out: 0,
            total_cost: 0.0,
            thinking_level: ThinkingLevel::Off,
            active_tools: Vec::new(),
            todos: Vec::new(),
            cwd: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| ".".to_string()),
            permission_service: config.permission_service,
            perm_queue: std::collections::VecDeque::new(),
            session_manager: config.session_manager,
            session_slot: config.session_slot,
            session_persist,
            skills: config.skills,
            is_busy: false,
            ctrl_c_count: 0,
            active_thread_count: 0,
            debug: false,
            warning: None,
            initial_messages: config.initial_messages,
            thread_entries: Vec::new(),
            thread_messages: HashMap::new(),
            thread_streaming: HashMap::new(),
            picker,
            slash_menu: SlashMenu::new(),
        }
    }

    // -----------------------------------------------------------------------
    // Model picker popup actions
    // -----------------------------------------------------------------------

    fn open_model_picker(&mut self, required: bool, preselect: Option<&str>) {
        self.picker.open(required, preselect);
    }

    fn apply_picker_action(&mut self, action: PickerAction) -> Cmd {
        match action {
            PickerAction::None => None,
            PickerAction::Close => self.scene.set_focus("editor"),
            PickerAction::SelectModel {
                provider,
                model_id,
                notice,
            } => {
                ai::register_builtin_providers();
                let model = ai::models::get_model(&provider, &model_id)
                    .or_else(|| ai::models::find_model(&model_id));
                let Some(model) = model else {
                    self.picker.open = true;
                    self.picker.required = true;
                    self.picker.error = Some(format!("Model '{}' was not found", model_id));
                    return None;
                };
                let id = model.id.clone();
                let ctx = model.context_window;
                self.agent.set_model((*model).clone());
                self.model_id = id.clone();
                self.context_window = ctx;
                if let Some(notice) = notice {
                    self.push_system_msg(&format!("[setup] {}", notice));
                }
                if let Err(e) = crate::config::save_default_model(&id) {
                    self.push_system_msg(&format!(
                        "[warn] could not save default model to ~/.forge/config.toml: {}",
                        e
                    ));
                }
                self.push_system_msg(&format!(
                    "[model: {}] Configuration ready. Type a message to chat.",
                    id
                ));
                self.sync_sidebar();
                self.refresh_chat_content();
                self.reset_to_editor()
            }
        }
    }

    // -----------------------------------------------------------------------
    // Slash-command menu navigator
    // -----------------------------------------------------------------------

    fn slash_menu_editor_top(&self) -> usize {
        layout::compute_layout(
            self.width,
            self.height,
            self.is_compact,
            self.editor_lines(),
        )
        .chat_h
    }

    fn slash_menu_items(&self) -> Vec<SlashMenuItem> {
        let mut items = vec![
            SlashMenuItem::new("/model", "Switch model (opens the model picker)", false),
            SlashMenuItem::new("/new", "Start a new session", false),
            SlashMenuItem::new(
                "/connect",
                "Show the connected provider, model, and API key",
                false,
            ),
            SlashMenuItem::new("/help", "Show commands and keybindings", false),
            SlashMenuItem::new("/clear", "Clear the conversation output", false),
            SlashMenuItem::new("/thinking", "Set thinking level: off|low|medium|high", true),
            SlashMenuItem::new("/compact", "Show token and context usage", false),
            SlashMenuItem::new("/sessions", "List sessions for this directory", false),
            SlashMenuItem::new("/resume", "Resume a session (latest or by id)", true),
            SlashMenuItem::new("/skills", "List available skills", false),
            SlashMenuItem::new("/yolo", "Toggle auto-approve for all tools", false),
            SlashMenuItem::new("/debug", "Toggle debug logging", false),
        ];
        for skill in &self.skills {
            items.push(SlashMenuItem::new(
                format!("/skill:{}", skill.name),
                skill.description.clone(),
                false,
            ));
        }
        items
    }

    fn apply_slash_menu_action(&mut self, action: SlashMenuAction) -> Cmd {
        match action {
            SlashMenuAction::Pass | SlashMenuAction::None => None,
            SlashMenuAction::Close => {
                self.slash_menu.close();
                None
            }
            SlashMenuAction::Complete(text) => {
                self.slash_menu.close();
                if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                    editor.set_value(&text);
                }
                None
            }
            SlashMenuAction::Run(command) => {
                self.slash_menu.close();
                if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                    editor.set_value("");
                }
                self.submit_prompt(command)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Chat content management — renders messages and pushes to ChatPane
    // -----------------------------------------------------------------------

    fn refresh_chat_content(&mut self) {
        let w = self
            .width
            .saturating_sub(if self.is_compact { 0 } else { 30 });
        let chat_focused = self.scene.focused() == Some("chat");
        let selected_msg = self
            .scene
            .pane_as::<ChatPane>("chat")
            .map(|p| p.selected_msg())
            .unwrap_or(0);
        let msg_count = self.messages.len();

        let mut content = String::new();
        for (i, msg) in self.messages.iter().enumerate() {
            if i > 0 {
                content.push('\n');
            }
            let focused = i == selected_msg && chat_focused;
            content.push_str(&msg.render(w, focused));
        }

        if let Some(chat) = self.scene.pane_as_mut::<ChatPane>("chat") {
            chat.set_content(&content, msg_count);
        }
    }

    fn push_system_msg(&mut self, text: &str) {
        self.messages.push(ChatMessage::ToolCall(ToolCallMessage {
            tool_call_id: None,
            tool_name: String::new(),
            header: text.to_string(),
            body: String::new(),
            status: ToolStatus::Success,
            expanded: false,
            diff_body: None,
        }));
        self.refresh_chat_content();
    }

    // -----------------------------------------------------------------------
    // Rebuild chat display from agent message history (for session resume)
    // -----------------------------------------------------------------------

    fn rebuild_chat_from_history(&mut self, messages: &[AgentMessage]) {
        // Track tool calls from assistant messages so we can match them with results
        let mut pending_tools: HashMap<String, (String, serde_json::Value)> = HashMap::new();

        for agent_msg in messages {
            let msg = match agent_msg {
                AgentMessage::Llm(m) => m,
                AgentMessage::Custom { .. } => continue,
            };

            match msg {
                ai::types::Message::User(user_msg) => {
                    let text = match &user_msg.content {
                        ai::types::UserContent::Text(s) => s.clone(),
                        ai::types::UserContent::Blocks(blocks) => blocks
                            .iter()
                            .filter_map(|b| {
                                if let ai::types::UserBlock::Text { text } = b {
                                    Some(text.as_str())
                                } else {
                                    None
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    };
                    if !text.is_empty() {
                        self.messages.push(ChatMessage::User(UserMessage { text }));
                    }
                }
                ai::types::Message::Assistant(asst_msg) => {
                    let mut text_parts = Vec::new();
                    let mut thinking = None;

                    for block in &asst_msg.content {
                        match block {
                            ai::types::ContentBlock::Text { text, .. } => {
                                text_parts.push(text.clone());
                            }
                            ai::types::ContentBlock::Thinking { thinking: t, .. } => {
                                thinking = Some(t.clone());
                            }
                            ai::types::ContentBlock::ToolCall {
                                id,
                                name,
                                arguments,
                                ..
                            } => {
                                // Stash for matching with ToolResult
                                pending_tools.insert(
                                    id.clone(),
                                    (
                                        name.clone(),
                                        serde_json::to_value(arguments).unwrap_or_default(),
                                    ),
                                );
                                let args_val = serde_json::to_value(arguments).unwrap_or_default();
                                let header = extract_tool_detail(name, &args_val);
                                let body = extract_tool_body(name, &args_val);
                                let expanded = body.is_some();
                                self.messages.push(ChatMessage::ToolCall(ToolCallMessage {
                                    tool_call_id: Some(id.clone()),
                                    tool_name: name.clone(),
                                    header,
                                    body: body.unwrap_or_default(),
                                    status: ToolStatus::Pending,
                                    expanded,
                                    diff_body: None,
                                }));
                            }
                            _ => {}
                        }
                    }

                    let content = text_parts.join("\n");
                    if !content.is_empty() || thinking.is_some() {
                        let rendered = if !content.is_empty() {
                            Some(ruse::glamour::render_dark(&content))
                        } else {
                            None
                        };
                        self.messages.push(ChatMessage::Assistant(AssistantMessage {
                            thinking,
                            thinking_expanded: false,
                            content,
                            rendered_content: rendered,
                            model_name: asst_msg.model.clone(),
                            is_streaming: false,
                        }));
                    }

                    // Accumulate token usage
                    self.tokens_in += asst_msg.usage.input;
                    self.tokens_out += asst_msg.usage.output;
                    self.total_cost += asst_msg.usage.cost.total;
                }
                ai::types::Message::ToolResult(tool_result) => {
                    let body_text = tool_result
                        .content
                        .iter()
                        .filter_map(|b| {
                            if let ai::types::UserBlock::Text { text } = b {
                                Some(text.as_str())
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");

                    // Find and update the matching pending tool call
                    for msg in self.messages.iter_mut().rev() {
                        if let ChatMessage::ToolCall(tc) = msg {
                            if tc.tool_call_id.as_deref() == Some(&tool_result.tool_call_id)
                                && tc.status == ToolStatus::Pending
                            {
                                tc.status = ToolStatus::Success;
                                tc.body = body_text;
                                break;
                            }
                        }
                    }
                    pending_tools.remove(&tool_result.tool_call_id);
                }
            }
        }

        self.refresh_chat_content();
        self.sync_sidebar();
    }

    // -----------------------------------------------------------------------
    // Sidebar data sync — pushes current state to SidebarPane
    // -----------------------------------------------------------------------

    fn sync_sidebar(&mut self) {
        let thinking_str = match self.thinking_level {
            ThinkingLevel::Off => "off",
            ThinkingLevel::Minimal => "minimal",
            ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            ThinkingLevel::XHigh => "xhigh",
        };
        let threads: Vec<SidebarThreadData> = self
            .thread_entries
            .iter()
            .map(|e| SidebarThreadData {
                alias: e.alias.clone(),
                status: e.status.to_sidebar_status(),
            })
            .collect();
        let data = SidebarData {
            session_id: self
                .session_slot
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().map(|sf| sf.id.clone())),
            model_id: self.model_id.clone(),
            tokens_in: self.tokens_in,
            tokens_out: self.tokens_out,
            context_window: self.context_window,
            total_cost: self.total_cost,
            thinking_level: thinking_str.to_string(),
            active_tools: self.active_tools.clone(),
            todos: self.todos.clone(),
            cwd: self.cwd.clone(),
            threads,
        };
        if let Some(sidebar) = self.scene.pane_as_mut::<SidebarPane>("sidebar") {
            sidebar.set_data(data);
        }
    }

    // -----------------------------------------------------------------------
    // Thread modal management
    // -----------------------------------------------------------------------

    fn sync_thread_modal(&mut self) {
        if !self.scene.contains("thread_modal") {
            return;
        }
        let thread_id = self
            .scene
            .pane_as::<ThreadModalPane>("thread_modal")
            .map(|p| p.thread_id.clone());
        if let Some(thread_id) = thread_id {
            let lo = layout::compute_layout(
                self.width,
                self.height,
                self.is_compact,
                self.editor_lines(),
            );
            let modal_w = (lo.chat_w * 80 / 100).max(40);
            let inner_w = modal_w.saturating_sub(4);

            let mut content = String::new();
            if let Some(msgs) = self.thread_messages.get(&thread_id) {
                for (i, msg) in msgs.iter().enumerate() {
                    if i > 0 {
                        content.push('\n');
                    }
                    content.push_str(&msg.render(inner_w, false));
                }
            }

            if let Some(modal) = self.scene.pane_as_mut::<ThreadModalPane>("thread_modal") {
                modal.set_content(&content);
            }
        }
    }

    fn open_thread_modal(&mut self, thread_idx: usize) -> Cmd {
        let entry = &self.thread_entries[thread_idx];
        let lo = layout::compute_layout(
            self.width,
            self.height,
            self.is_compact,
            self.editor_lines(),
        );
        let modal_w = (lo.chat_w * 80 / 100).max(40);
        let modal_h = (lo.chat_h * 80 / 100).max(10);
        let modal_x = (lo.chat_w.saturating_sub(modal_w)) / 2;
        let modal_y = (lo.chat_h.saturating_sub(modal_h)) / 2;

        let pane = ThreadModalPane::new(
            entry.thread_id.clone(),
            entry.alias.clone(),
            entry.task.clone(),
            entry.model.clone(),
            entry.status.to_sidebar_status(),
            modal_w,
            modal_h,
        );

        let layout = PaneLayout::new(
            Rect::new(
                modal_x as u16,
                modal_y as u16,
                modal_w as u16,
                modal_h as u16,
            ),
            1,
        );

        self.scene.add("thread_modal", pane, layout);
        self.sync_thread_modal();
        self.scene.set_focus("thread_modal")
    }

    fn close_thread_modal(&mut self) -> Cmd {
        self.scene.remove("thread_modal");
        self.scene.set_focus("sidebar")
    }

    // -----------------------------------------------------------------------
    // Layout recomputation
    // -----------------------------------------------------------------------

    fn editor_lines(&self) -> usize {
        self.scene
            .pane_as::<EditorPane>("editor")
            .map(|e| e.visual_lines())
            .unwrap_or(1)
    }

    fn recompute_layout(&mut self) {
        let lo = layout::compute_layout(
            self.width,
            self.height,
            self.is_compact,
            self.editor_lines(),
        );
        let chat_h = lo.chat_h as u16;
        let chat_w = lo.chat_w as u16;
        let sidebar_w = lo.sidebar_w as u16;

        // Chat pane
        self.scene
            .set_layout("chat", PaneLayout::new(Rect::new(0, 0, chat_w, chat_h), 0));
        if let Some(chat) = self.scene.pane_as_mut::<ChatPane>("chat") {
            chat.resize(lo.chat_w, lo.chat_h);
        }

        // Sidebar pane (hidden when compact)
        self.scene.set_layout(
            "sidebar",
            PaneLayout {
                rect: Rect::new(chat_w, 0, sidebar_w, chat_h),
                z: 0,
                visible: !self.is_compact,
            },
        );
        if let Some(sidebar) = self.scene.pane_as_mut::<SidebarPane>("sidebar") {
            sidebar.set_size(lo.sidebar_w, lo.chat_h);
        }

        // Editor pane (invisible — rendered manually, but needs width for TextInput)
        // Subtract 4 for the "  > " prompt prefix so TextInput wraps correctly
        if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
            editor.set_width(lo.chat_w.saturating_sub(4));
        }

        // Thread modal (if open)
        if self.scene.contains("thread_modal") {
            let modal_w = (lo.chat_w * 80 / 100).max(40);
            let modal_h = (lo.chat_h * 80 / 100).max(10);
            let modal_x = (lo.chat_w.saturating_sub(modal_w)) / 2;
            let modal_y = (lo.chat_h.saturating_sub(modal_h)) / 2;
            self.scene.set_layout(
                "thread_modal",
                PaneLayout::new(
                    Rect::new(
                        modal_x as u16,
                        modal_y as u16,
                        modal_w as u16,
                        modal_h as u16,
                    ),
                    1,
                ),
            );
            if let Some(modal) = self.scene.pane_as_mut::<ThreadModalPane>("thread_modal") {
                modal.resize(modal_w, modal_h);
            }
        }

        self.sync_sidebar();
        self.refresh_chat_content();
    }

    // -----------------------------------------------------------------------
    // Focus cycling
    // -----------------------------------------------------------------------

    fn cycle_focus(&mut self) -> Cmd {
        let focused = self.scene.focused().map(|s| s.to_string());
        match focused.as_deref() {
            Some("editor") => {
                // Editor → Chat
                self.scene.set_focus("chat");
                self.refresh_chat_content();
                None
            }
            Some("chat") => {
                // Chat → Sidebar (if not compact and threads exist)
                if !self.is_compact && !self.thread_entries.is_empty() {
                    self.scene.set_focus("sidebar")
                } else {
                    self.reset_to_editor()
                }
            }
            Some("sidebar") => self.reset_to_editor(),
            _ => self.reset_to_editor(),
        }
    }

    fn reset_to_editor(&mut self) -> Cmd {
        if let Some(chat) = self.scene.pane_as_mut::<ChatPane>("chat") {
            chat.set_scroll_follow(true);
            chat.goto_bottom();
        }
        self.refresh_chat_content();
        self.scene.set_focus("editor")
    }

    // -----------------------------------------------------------------------
    // Slash commands
    // -----------------------------------------------------------------------

    fn all_slash_commands(&self) -> Vec<String> {
        let mut cmds = Vec::new();
        for skill in &self.skills {
            cmds.push(format!("/skill:{}", skill.name));
        }
        cmds.extend([
            "/help".into(),
            "/new".into(),
            "/connect".into(),
            "/clear".into(),
            "/model".into(),
            "/thinking".into(),
            "/skills".into(),
            "/compact".into(),
            "/sessions".into(),
            "/resume".into(),
            "/yolo".into(),
            "/debug".into(),
        ]);
        cmds
    }

    fn handle_slash_command(&mut self, input: &str) -> Option<Option<String>> {
        let input = input.trim();
        if !input.starts_with('/') {
            return None;
        }

        let (cmd, args) = input
            .split_once(' ')
            .map(|(c, a)| (c, a.trim()))
            .unwrap_or((input, ""));

        match cmd {
            "/help" => {
                let commands = [
                    ("/help", "Show this help"),
                    ("/new", "Start a new session (clears the conversation)"),
                    (
                        "/connect",
                        "Show the connected provider, model, and API key",
                    ),
                    ("/clear", "Clear output"),
                    ("/model [id]", "Switch model (opens picker without id)"),
                    ("/thinking <level>", "Set thinking: off|low|medium|high"),
                    ("/skills", "List available skills"),
                    ("/compact", "Show token/context stats"),
                    ("/sessions", "List sessions for this directory"),
                    ("/resume [id]", "Resume a session (latest if no id)"),
                    ("/yolo", "Toggle auto-approve all tools"),
                    ("/debug", "Toggle debug logging"),
                    ("/skill:<name>", "Run a skill"),
                ];
                let mut text = String::from("Commands:\n");
                for (name, desc) in commands {
                    text.push_str(&format!("  {:<24} {}\n", name, desc));
                }
                text.push_str("\nKeybindings:\n");
                let keys = [
                    ("Ctrl-T", "Cycle thinking level"),
                    ("Ctrl-C", "Abort / exit"),
                    ("Ctrl-D", "Exit"),
                    ("Tab", "Cycle focus (editor/chat/sidebar)"),
                    ("j/k", "Scroll / navigate"),
                    ("J/K", "Jump between messages"),
                    ("Space", "Expand/collapse"),
                    ("Enter", "Inspect thread (sidebar)"),
                    ("Esc", "Close modal / back"),
                ];
                for (key, desc) in keys {
                    text.push_str(&format!("  {:<24} {}\n", key, desc));
                }
                self.push_system_msg(&text);
                Some(None)
            }
            "/new" => {
                self.start_new_session();
                Some(None)
            }
            "/connect" => {
                self.show_connection_info();
                Some(None)
            }
            "/clear" => {
                self.messages.clear();
                if let Some(chat) = self.scene.pane_as_mut::<ChatPane>("chat") {
                    chat.set_selected_msg(0);
                    chat.set_scroll_follow(true);
                }
                self.refresh_chat_content();
                Some(None)
            }
            "/model" => {
                if args.is_empty() {
                    let current = self.model_id.clone();
                    self.open_model_picker(false, Some(&current));
                } else {
                    ai::register_builtin_providers();
                    match ai::models::find_model(args) {
                        Some(model) => {
                            let new_id = model.id.clone();
                            let ctx = model.context_window;
                            self.agent.set_model((*model).clone());
                            self.model_id = new_id.clone();
                            self.context_window = ctx;
                            self.push_system_msg(&format!("[model: {}]", new_id));
                            self.sync_sidebar();
                        }
                        None => {
                            self.push_system_msg(&format!("Unknown model '{}'", args));
                        }
                    }
                }
                Some(None)
            }
            "/thinking" => {
                if args.is_empty() {
                    let label = format!("{:?}", self.thinking_level).to_lowercase();
                    self.push_system_msg(&format!(
                        "Current thinking level: {}\nUsage: /thinking <off|low|medium|high>",
                        label
                    ));
                } else {
                    let level: Result<ThinkingLevel, _> =
                        serde_json::from_value(serde_json::Value::String(args.to_string()));
                    match level {
                        Ok(l) => {
                            self.agent.set_thinking_level(l.clone());
                            self.thinking_level = l;
                            let label = format!("{:?}", self.thinking_level).to_lowercase();
                            self.push_system_msg(&format!("[thinking: {}]", label));
                            self.sync_sidebar();
                        }
                        Err(_) => {
                            self.push_system_msg(&format!(
                                "Invalid thinking level '{}'. Use: off, low, medium, high, xhigh",
                                args
                            ));
                        }
                    }
                }
                Some(None)
            }
            "/skills" => {
                if self.skills.is_empty() {
                    self.push_system_msg("No skills loaded.");
                } else {
                    let mut text = String::from("Available skills:\n");
                    for s in &self.skills {
                        text.push_str(&format!("  /skill:{:<16} {}\n", s.name, s.description));
                    }
                    self.push_system_msg(&text);
                }
                Some(None)
            }
            "/compact" => {
                let ctx_pct = if self.context_window > 0 {
                    (self.tokens_in + self.tokens_out) as f64 / self.context_window as f64 * 100.0
                } else {
                    0.0
                };
                self.push_system_msg(&format!(
                    "Tokens: {} in, {} out | Context: {:.1}% of {} | Cost: ${:.4}",
                    self.tokens_in, self.tokens_out, ctx_pct, self.context_window, self.total_cost
                ));
                Some(None)
            }
            "/sessions" => {
                let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                match self.session_manager.list_for_cwd(&cwd) {
                    Ok(sessions) if sessions.is_empty() => {
                        self.push_system_msg("No sessions for this directory.");
                    }
                    Ok(sessions) => {
                        let mut text = String::from("Sessions:\n");
                        for (id, ts, count) in sessions.iter().take(10) {
                            let date = ts.split('T').next().unwrap_or(ts);
                            let time = ts
                                .split('T')
                                .nth(1)
                                .and_then(|t| t.split('.').next())
                                .unwrap_or("");
                            text.push_str(&format!(
                                "  {} {} {} ({} msgs)\n",
                                id, date, time, count
                            ));
                        }
                        text.push_str("Use /resume <id> to resume a session.");
                        self.push_system_msg(&text);
                    }
                    Err(e) => {
                        self.push_system_msg(&format!("Error listing sessions: {}", e));
                    }
                }
                Some(None)
            }
            "/resume" => {
                let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                let session_id = if args.is_empty() {
                    match self.session_manager.latest_for_cwd(&cwd) {
                        Ok(Some(id)) => id,
                        Ok(None) => {
                            self.push_system_msg("No sessions found for this directory.");
                            return Some(None);
                        }
                        Err(e) => {
                            self.push_system_msg(&format!("Error: {}", e));
                            return Some(None);
                        }
                    }
                } else {
                    args.to_string()
                };

                match self.session_manager.load(&session_id) {
                    Ok(messages) => {
                        let count = messages.len();
                        // Clear current chat and rebuild from history
                        self.messages.clear();
                        self.rebuild_chat_from_history(&messages);
                        self.agent.replace_messages(messages);
                        self.push_system_msg(&format!(
                            "[resumed session {} ({} messages)]",
                            session_id, count
                        ));
                    }
                    Err(e) => {
                        self.push_system_msg(&format!(
                            "Error loading session '{}': {}",
                            session_id, e
                        ));
                    }
                }
                Some(None)
            }
            "/yolo" => {
                let new_state = !self.permission_service.is_yolo();
                self.permission_service.set_yolo(new_state);
                self.push_system_msg(&format!("[yolo: {}]", if new_state { "on" } else { "off" }));
                Some(None)
            }
            "/debug" => {
                self.debug = !self.debug;
                self.push_system_msg(&format!(
                    "[debug: {}]",
                    if self.debug { "on" } else { "off" }
                ));
                Some(None)
            }
            _ if cmd.starts_with("/skill:") => {
                let skill_name = &cmd[7..];
                match skills::expand_skill_command(input, &self.skills) {
                    Some(expanded) => {
                        self.push_system_msg(&format!("[skill: {}]", skill_name));
                        Some(Some(expanded))
                    }
                    None => {
                        self.push_system_msg(&format!("Unknown skill '{}'", skill_name));
                        Some(None)
                    }
                }
            }
            _ => {
                self.push_system_msg(&format!(
                    "Unknown command '{}'. Type /help for available commands.",
                    cmd
                ));
                Some(None)
            }
        }
    }

    /// `/new` — start a fresh conversation and (when persistent) a new session file.
    fn start_new_session(&mut self) {
        // Reset the in-memory conversation and per-session metrics.
        self.messages.clear();
        self.agent.replace_messages(Vec::new());
        self.streaming = None;
        self.thread_entries.clear();
        self.thread_messages.clear();
        self.thread_streaming.clear();
        self.active_tools.clear();
        self.tokens_in = 0;
        self.tokens_out = 0;
        self.total_cost = 0.0;
        if let Some(chat) = self.scene.pane_as_mut::<ChatPane>("chat") {
            chat.set_selected_msg(0);
            chat.set_scroll_follow(true);
        }

        let mut notice = "[new session] Conversation cleared".to_string();
        if self.session_persist {
            let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            match self.session_manager.create(&cwd) {
                Ok(sf) => {
                    let id = sf.id.clone();
                    let path = sf.path.clone();
                    *self.session_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Arc::new(sf));
                    notice = format!(
                        "[new session {}] Conversation cleared · saving to {}",
                        id,
                        path.display()
                    );
                }
                Err(e) => {
                    notice = format!("[warn] could not create new session: {}", e);
                }
            }
        }
        self.push_system_msg(&notice);
        self.sync_sidebar();
    }

    /// `/connect` — show the provider, model, API key status, and session.
    fn show_connection_info(&mut self) {
        ai::register_builtin_providers();
        let model = ai::models::find_model(&self.model_id);
        let provider = model
            .as_ref()
            .map(|m| m.provider.clone())
            .unwrap_or_else(|| "unknown".to_string());
        let api = model.as_ref().map(|m| m.api.clone()).unwrap_or_default();
        let env_var = ai::providers::api_key_env_var(&provider);
        let key_status = if crate::config::provider_configured(&provider) {
            "configured"
        } else {
            "not set"
        };
        let session_id = self
            .session_slot
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|sf| sf.id.clone()));

        let mut text = String::from("[connect] Connected service\n");
        text.push_str(&format!("  Provider : {}\n", provider));
        text.push_str(&format!("  Model    : {}\n", self.model_id));
        if !api.is_empty() {
            text.push_str(&format!("  API      : {}\n", api));
        }
        text.push_str(&format!("  API key  : {} ({})\n", key_status, env_var));
        if let Some(id) = session_id {
            text.push_str(&format!("  Session  : {}\n", id));
        }
        text.push_str("Use /model to switch provider or model.");
        self.push_system_msg(&text);
    }

    // -----------------------------------------------------------------------
    // Thinking level cycling
    // -----------------------------------------------------------------------

    fn cycle_thinking(&mut self) {
        self.thinking_level = match self.thinking_level {
            ThinkingLevel::Off => ThinkingLevel::Low,
            ThinkingLevel::Minimal | ThinkingLevel::Low => ThinkingLevel::Medium,
            ThinkingLevel::Medium => ThinkingLevel::High,
            ThinkingLevel::High | ThinkingLevel::XHigh => ThinkingLevel::Off,
        };
        self.agent.set_thinking_level(self.thinking_level.clone());
        let label = format!("{:?}", self.thinking_level).to_lowercase();
        self.push_system_msg(&format!("[thinking: {}]", label));
        self.sync_sidebar();
    }

    // -----------------------------------------------------------------------
    // Agent event handling — mutates shared state, syncs panes
    // -----------------------------------------------------------------------

    fn handle_forge_msg(&mut self, forge_msg: &ForgeMsg) -> Cmd {
        match forge_msg {
            ForgeMsg::AgentEvent(event) => self.handle_agent_event(event),
            ForgeMsg::PermissionRequest {
                tool_name,
                description,
                resp_tx,
            } => {
                self.perm_queue.push_back(PendingPermission {
                    tool_name: tool_name.clone(),
                    description: description.clone(),
                    resp_tx: resp_tx.clone(),
                });
                None
            }
            ForgeMsg::SpinnerTick => {
                if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                    editor.tick_spinner();
                }
                if self.is_busy {
                    self.refresh_chat_content();
                    Some(ruse::runtime::CmdInner::Async(Box::pin(async {
                        tokio::time::sleep(GradientSpinner::tick_duration()).await;
                        Msg::custom(ForgeMsg::SpinnerTick)
                    })))
                } else {
                    None
                }
            }
            ForgeMsg::Warning(msg) => {
                self.warning = Some(msg.clone());
                self.is_busy = false;
                if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                    editor.set_busy(false);
                }
                Some(ruse::runtime::CmdInner::Async(Box::pin(async {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    Msg::custom(ForgeMsg::ClearWarning)
                })))
            }
            ForgeMsg::ClearWarning => {
                self.warning = None;
                None
            }
        }
    }

    fn handle_agent_event(&mut self, event: &AgentEvent) -> Cmd {
        match event {
            AgentEvent::MessageUpdate {
                assistant_event, ..
            } => {
                match assistant_event.as_ref() {
                    AssistantMessageEvent::TextDelta { delta, partial, .. } => {
                        if self.streaming.is_none() {
                            self.messages.push(ChatMessage::Assistant(AssistantMessage {
                                thinking: None,
                                thinking_expanded: false,
                                content: String::new(),
                                rendered_content: None,
                                // Attribute to the model actually answering,
                                // which may differ after a provider fallback.
                                model_name: partial.model.clone(),
                                is_streaming: true,
                            }));
                            self.streaming = Some(StreamingState {
                                assistant_msg_idx: self.messages.len() - 1,
                                assistant_buf: String::new(),
                                thinking_buf: String::new(),
                            });
                        }
                        if let Some(ref mut stream) = self.streaming {
                            stream.assistant_buf.push_str(delta);
                            if let Some(ChatMessage::Assistant(a)) =
                                self.messages.get_mut(stream.assistant_msg_idx)
                            {
                                a.content.clone_from(&stream.assistant_buf);
                            }
                        }
                        self.refresh_chat_content();
                    }
                    AssistantMessageEvent::ThinkingDelta { delta, partial, .. } => {
                        if self.streaming.is_none() {
                            self.messages.push(ChatMessage::Assistant(AssistantMessage {
                                thinking: Some(String::new()),
                                thinking_expanded: false,
                                content: String::new(),
                                rendered_content: None,
                                model_name: partial.model.clone(),
                                is_streaming: true,
                            }));
                            self.streaming = Some(StreamingState {
                                assistant_msg_idx: self.messages.len() - 1,
                                assistant_buf: String::new(),
                                thinking_buf: String::new(),
                            });
                        }
                        if let Some(ref mut stream) = self.streaming {
                            stream.thinking_buf.push_str(delta);
                            if let Some(ChatMessage::Assistant(a)) =
                                self.messages.get_mut(stream.assistant_msg_idx)
                            {
                                a.thinking = Some(stream.thinking_buf.clone());
                            }
                        }
                        self.refresh_chat_content();
                    }
                    _ => {}
                }
                None
            }

            AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                thread_alias,
                ..
            } => {
                if tool_name == "thread" {
                    return None;
                }
                let header = extract_tool_detail(tool_name, args);
                let body = extract_tool_body(tool_name, args);
                let expanded = body.is_some();
                let display_name = if let Some(alias) = thread_alias {
                    format!("[{}] {}", alias, tool_name)
                } else {
                    tool_name.clone()
                };
                self.messages.push(ChatMessage::ToolCall(ToolCallMessage {
                    tool_call_id: Some(tool_call_id.clone()),
                    tool_name: display_name,
                    header,
                    body: body.unwrap_or_default(),
                    status: ToolStatus::Pending,
                    expanded,
                    diff_body: None,
                }));
                self.active_tools.push(tool_name.clone());
                self.refresh_chat_content();
                self.sync_sidebar();
                None
            }

            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                ..
            } => {
                if tool_name == "thread" {
                    return None;
                }
                let body_text = result
                    .content
                    .iter()
                    .filter_map(|b| {
                        if let ai::types::UserBlock::Text { text } = b {
                            Some(text.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                // Render diff view for file edits / new file creation
                let diff_view = if !*is_error {
                    let chat_w = self
                        .width
                        .saturating_sub(if self.is_compact { 0 } else { 30 });
                    match tool_name.as_str() {
                        "file_edit" => result
                            .details
                            .as_ref()
                            .and_then(|d| super::chat::diff::render_edit_diff(d, chat_w)),
                        "file_write" => result
                            .details
                            .as_ref()
                            .and_then(|d| super::chat::diff::render_create_diff(d, chat_w)),
                        _ => None,
                    }
                } else {
                    None
                };

                for msg in self.messages.iter_mut().rev() {
                    if let ChatMessage::ToolCall(tc) = msg {
                        if tc.tool_call_id.as_deref() == Some(tool_call_id)
                            && tc.status == ToolStatus::Pending
                        {
                            tc.status = if *is_error {
                                ToolStatus::Error
                            } else {
                                ToolStatus::Success
                            };
                            tc.body = body_text.clone();
                            tc.diff_body = diff_view.clone();
                            break;
                        }
                    }
                }
                if tool_name == "todo" {
                    if let Some(details) = &result.details {
                        if let Ok(items) = serde_json::from_value::<Vec<crate::tools::TodoItem>>(
                            details.get("todos").cloned().unwrap_or_default(),
                        ) {
                            self.todos = items;
                        }
                    }
                }
                self.active_tools.retain(|t| t != tool_name);
                self.refresh_chat_content();
                self.sync_sidebar();
                None
            }

            AgentEvent::TurnEnd { message, .. } => {
                let mut error_text: Option<String> = None;
                if let AgentMessage::Llm(ai::types::Message::Assistant(am)) = message {
                    self.tokens_in += am.usage.input;
                    self.tokens_out += am.usage.output;
                    self.total_cost += am.usage.cost.total;
                    if am.stop_reason == ai::types::StopReason::Error {
                        error_text = Some(concise_error(
                            am.error_message.as_deref().unwrap_or("request failed"),
                        ));
                    }
                    if let Some(stream) = self.streaming.take() {
                        if let Some(ChatMessage::Assistant(a)) =
                            self.messages.get_mut(stream.assistant_msg_idx)
                        {
                            a.is_streaming = false;
                            // Attribute the reply to the model that actually
                            // answered (may differ after a fallback).
                            a.model_name = am.model.clone();
                            a.rendered_content = Some(ruse::glamour::render_dark(&a.content));
                        }
                        self.refresh_chat_content();
                    }
                } else if let Some(stream) = self.streaming.take() {
                    if let Some(ChatMessage::Assistant(a)) =
                        self.messages.get_mut(stream.assistant_msg_idx)
                    {
                        a.is_streaming = false;
                        a.rendered_content = Some(ruse::glamour::render_dark(&a.content));
                    }
                    self.refresh_chat_content();
                }
                if let Some(err) = error_text {
                    self.push_system_msg(&format!("[error] {}", err));
                }
                self.sync_sidebar();
                None
            }

            AgentEvent::ThreadStart {
                thread_id,
                alias,
                task,
                model,
            } => {
                self.active_thread_count += 1;
                let header = format!("{}: {}", alias, task.chars().take(60).collect::<String>());
                self.messages.push(ChatMessage::ToolCall(ToolCallMessage {
                    tool_call_id: None,
                    tool_name: "thread".to_string(),
                    header,
                    body: String::new(),
                    status: ToolStatus::Pending,
                    expanded: false,
                    diff_body: None,
                }));
                self.active_tools.push(format!("thread:{}", alias));
                self.thread_entries.push(ThreadEntry {
                    thread_id: thread_id.clone(),
                    alias: alias.clone(),
                    task: task.clone(),
                    model: model.clone(),
                    status: ThreadEntryStatus::Running,
                });
                self.thread_messages.entry(thread_id.clone()).or_default();
                self.refresh_chat_content();
                self.sync_sidebar();
                None
            }

            AgentEvent::ThreadEnd {
                thread_id,
                alias,
                outcome,
                ..
            } => {
                self.active_thread_count = self.active_thread_count.saturating_sub(1);
                self.active_tools
                    .retain(|t| t != &format!("thread:{}", alias));
                for msg in self.messages.iter_mut().rev() {
                    if let ChatMessage::ToolCall(tc) = msg {
                        if tc.tool_name == "thread" && tc.header.starts_with(&format!("{}:", alias))
                        {
                            tc.status = match outcome {
                                agent::thread::ThreadOutcome::Completed { .. } => {
                                    ToolStatus::Success
                                }
                                _ => ToolStatus::Error,
                            };
                            break;
                        }
                    }
                }
                let new_status = match outcome {
                    agent::thread::ThreadOutcome::Completed { .. } => ThreadEntryStatus::Completed,
                    _ => ThreadEntryStatus::Failed,
                };
                if let Some(entry) = self.thread_entries.iter_mut().find(|e| e.alias == *alias) {
                    entry.status = new_status;
                }

                // Append outcome summary to thread message buffer for the modal
                let outcome_text = format!("[{}] {}", outcome.status_str(), outcome.result_text());
                let outcome_status = match outcome {
                    agent::thread::ThreadOutcome::Completed { .. } => ToolStatus::Success,
                    _ => ToolStatus::Error,
                };
                if let Some(thread_msgs) = self.thread_messages.get_mut(thread_id) {
                    thread_msgs.push(ChatMessage::ToolCall(ToolCallMessage {
                        tool_call_id: None,
                        tool_name: String::new(),
                        header: outcome_text,
                        body: String::new(),
                        status: outcome_status,
                        expanded: false,
                        diff_body: None,
                    }));
                }

                // Update thread modal status if it's showing this thread
                if self.scene.contains("thread_modal") {
                    if let Some(modal) = self.scene.pane_as_mut::<ThreadModalPane>("thread_modal") {
                        modal.set_status(new_status.to_sidebar_status());
                    }
                }
                self.refresh_chat_content();
                self.sync_sidebar();
                self.sync_thread_modal();
                None
            }

            AgentEvent::AgentEnd { .. } => {
                if let Some(stream) = self.streaming.take() {
                    if let Some(ChatMessage::Assistant(a)) =
                        self.messages.get_mut(stream.assistant_msg_idx)
                    {
                        a.is_streaming = false;
                        a.rendered_content = Some(ruse::glamour::render_dark(&a.content));
                    }
                }
                self.is_busy = false;
                if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                    editor.set_busy(false);
                }
                self.active_tools.clear();
                self.refresh_chat_content();
                self.sync_sidebar();
                None
            }

            AgentEvent::ThreadEvent {
                thread_id,
                alias: _,
                event,
            } => {
                self.handle_thread_event(thread_id, event);
                self.sync_thread_modal();
                None
            }

            // ModelFallback is intentionally silent in the TUI: the reply is
            // attributed to the model that actually answered (see TurnEnd), so
            // a provider outage does not need a scary error banner. The CLI
            // and traces still record the fallback.
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Thread event handling (for inspector modal)
    // -----------------------------------------------------------------------

    fn handle_thread_event(&mut self, thread_id: &str, event: &AgentEvent) {
        let msgs = self
            .thread_messages
            .entry(thread_id.to_string())
            .or_default();

        match event {
            AgentEvent::MessageUpdate {
                assistant_event, ..
            } => match assistant_event.as_ref() {
                AssistantMessageEvent::TextDelta { delta, .. } => {
                    let stream = self
                        .thread_streaming
                        .entry(thread_id.to_string())
                        .or_insert_with(|| {
                            msgs.push(ChatMessage::Assistant(AssistantMessage {
                                thinking: None,
                                thinking_expanded: false,
                                content: String::new(),
                                rendered_content: None,
                                model_name: String::new(),
                                is_streaming: true,
                            }));
                            StreamingState {
                                assistant_msg_idx: msgs.len() - 1,
                                assistant_buf: String::new(),
                                thinking_buf: String::new(),
                            }
                        });
                    stream.assistant_buf.push_str(delta);
                    if let Some(ChatMessage::Assistant(a)) = msgs.get_mut(stream.assistant_msg_idx)
                    {
                        a.content.clone_from(&stream.assistant_buf);
                    }
                }
                AssistantMessageEvent::ThinkingDelta { delta, .. } => {
                    let stream = self
                        .thread_streaming
                        .entry(thread_id.to_string())
                        .or_insert_with(|| {
                            msgs.push(ChatMessage::Assistant(AssistantMessage {
                                thinking: Some(String::new()),
                                thinking_expanded: false,
                                content: String::new(),
                                rendered_content: None,
                                model_name: String::new(),
                                is_streaming: true,
                            }));
                            StreamingState {
                                assistant_msg_idx: msgs.len() - 1,
                                assistant_buf: String::new(),
                                thinking_buf: String::new(),
                            }
                        });
                    stream.thinking_buf.push_str(delta);
                    if let Some(ChatMessage::Assistant(a)) = msgs.get_mut(stream.assistant_msg_idx)
                    {
                        a.thinking = Some(stream.thinking_buf.clone());
                    }
                }
                _ => {}
            },

            AgentEvent::TurnEnd { .. } => {
                if let Some(stream) = self.thread_streaming.remove(thread_id) {
                    if let Some(ChatMessage::Assistant(a)) = msgs.get_mut(stream.assistant_msg_idx)
                    {
                        a.is_streaming = false;
                        a.rendered_content = Some(ruse::glamour::render_dark(&a.content));
                    }
                }
            }

            AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                ..
            } => {
                let header = extract_tool_detail(tool_name, args);
                let body = extract_tool_body(tool_name, args);
                let expanded = body.is_some();
                msgs.push(ChatMessage::ToolCall(ToolCallMessage {
                    tool_call_id: Some(tool_call_id.clone()),
                    tool_name: tool_name.clone(),
                    header,
                    body: body.unwrap_or_default(),
                    status: ToolStatus::Pending,
                    expanded,
                    diff_body: None,
                }));
            }

            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                ..
            } => {
                let body_text = result
                    .content
                    .iter()
                    .filter_map(|b| {
                        if let ai::types::UserBlock::Text { text } = b {
                            Some(text.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let diff_view = if !*is_error {
                    let chat_w = self
                        .width
                        .saturating_sub(if self.is_compact { 0 } else { 30 });
                    match tool_name.as_str() {
                        "file_edit" => result
                            .details
                            .as_ref()
                            .and_then(|d| super::chat::diff::render_edit_diff(d, chat_w)),
                        "file_write" => result
                            .details
                            .as_ref()
                            .and_then(|d| super::chat::diff::render_create_diff(d, chat_w)),
                        _ => None,
                    }
                } else {
                    None
                };
                for msg in msgs.iter_mut().rev() {
                    if let ChatMessage::ToolCall(tc) = msg {
                        if tc.tool_call_id.as_deref() == Some(tool_call_id)
                            && tc.status == ToolStatus::Pending
                        {
                            tc.status = if *is_error {
                                ToolStatus::Error
                            } else {
                                ToolStatus::Success
                            };
                            tc.body = body_text;
                            tc.diff_body = diff_view;
                            break;
                        }
                    }
                }
            }

            AgentEvent::AgentEnd { .. } => {
                if let Some(stream) = self.thread_streaming.remove(thread_id) {
                    if let Some(ChatMessage::Assistant(a)) = msgs.get_mut(stream.assistant_msg_idx)
                    {
                        a.is_streaming = false;
                        a.rendered_content = Some(ruse::glamour::render_dark(&a.content));
                    }
                }
            }

            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Submit prompt
    // -----------------------------------------------------------------------

    fn submit_prompt(&mut self, raw_input: String) -> Cmd {
        // Try slash command first
        let prompt_text = match self.handle_slash_command(&raw_input) {
            Some(None) => return None,        // handled locally
            Some(Some(expanded)) => expanded, // skill expansion
            None => raw_input.clone(),        // normal prompt
        };

        // Add user message
        self.messages
            .push(ChatMessage::User(UserMessage { text: raw_input }));
        self.is_busy = true;
        if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
            editor.set_busy(true);
        }
        if let Some(chat) = self.scene.pane_as_mut::<ChatPane>("chat") {
            chat.set_scroll_follow(true);
        }
        self.refresh_chat_content();

        // Start spinner
        let spinner_cmd: Cmd = Some(ruse::runtime::CmdInner::Async(Box::pin(async {
            tokio::time::sleep(GradientSpinner::tick_duration()).await;
            Msg::custom(ForgeMsg::SpinnerTick)
        })));

        // Spawn agent prompt
        let agent = Arc::clone(&self.agent);
        let prompt_cmd: Cmd = Some(ruse::runtime::CmdInner::Async(Box::pin(async move {
            if let Err(e) = agent.prompt(prompt_text).await {
                return Msg::custom(ForgeMsg::Warning(format!("{}", e)));
            }
            Msg::custom(ForgeMsg::AgentEvent(AgentEvent::AgentEnd {
                messages: Vec::new(),
            }))
        })));

        ruse::runtime::batch(vec![spinner_cmd, prompt_cmd])
    }

    // -----------------------------------------------------------------------
    // Process pane actions after scene.update()
    // -----------------------------------------------------------------------

    fn process_pane_actions(&mut self) -> Cmd {
        // EditorPane: submit
        let submit_text = self
            .scene
            .pane_as_mut::<EditorPane>("editor")
            .and_then(|e| e.take_submit());
        if let Some(text) = submit_text {
            return self.submit_prompt(text);
        }

        // ChatPane: message selection / expand toggle
        let actions = self
            .scene
            .pane_as_mut::<ChatPane>("chat")
            .map(|c| c.take_actions())
            .unwrap_or_default();
        let mut needs_refresh = false;
        for action in actions {
            match action {
                ChatAction::SelectMsg => {
                    needs_refresh = true;
                }
                ChatAction::ToggleExpand(idx) => {
                    if let Some(ChatMessage::ToolCall(tc)) = self.messages.get_mut(idx) {
                        tc.expanded = !tc.expanded;
                        needs_refresh = true;
                    } else if let Some(ChatMessage::Assistant(a)) = self.messages.get_mut(idx) {
                        a.thinking_expanded = !a.thinking_expanded;
                        needs_refresh = true;
                    }
                }
            }
        }
        if needs_refresh {
            self.refresh_chat_content();
        }

        // SidebarPane: open thread / back
        let sidebar_action = self
            .scene
            .pane_as_mut::<SidebarPane>("sidebar")
            .and_then(|s| s.take_action());
        if let Some(action) = sidebar_action {
            match action {
                SidebarAction::OpenThread(idx) => {
                    if idx < self.thread_entries.len() {
                        return self.open_thread_modal(idx);
                    }
                }
                SidebarAction::Back => {
                    return self.reset_to_editor();
                }
            }
        }

        // ThreadModalPane: close
        let should_close = self
            .scene
            .pane_as::<ThreadModalPane>("thread_modal")
            .map(|m| m.should_close())
            .unwrap_or(false);
        if should_close {
            return self.close_thread_modal();
        }

        None
    }
}

// ---------------------------------------------------------------------------
// Model trait implementation
// ---------------------------------------------------------------------------

impl Model for ForgeModel {
    fn init(&mut self) -> Cmd {
        // Push initial slash commands to editor pane
        let cmds = self.all_slash_commands();
        if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
            editor.set_slash_commands(cmds);
        }
        // Populate the slash-command menu navigator
        let items = self.slash_menu_items();
        self.slash_menu.set_items(items);

        // Rebuild chat display from resumed session history
        let history = std::mem::take(&mut self.initial_messages);
        if !history.is_empty() {
            self.rebuild_chat_from_history(&history);
        }

        self.sync_sidebar();
        self.scene.set_focus("editor")
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        // 1. Intercept ForgeMsg (Custom) before Scene
        if let Some(forge_msg) = msg.downcast_ref::<ForgeMsg>() {
            let cmd = self.handle_forge_msg(forge_msg);
            let action_cmd = self.process_pane_actions();
            return ruse::runtime::batch(vec![cmd, action_cmd]);
        }

        // 2. Permission interception — handles ALL keys while queue non-empty
        if !self.perm_queue.is_empty() {
            if let Msg::KeyPress(key) = &msg {
                match key.code {
                    KeyCode::Char('a') | KeyCode::Char('y') => {
                        if let Some(perm) = self.perm_queue.pop_front() {
                            let _ = perm.resp_tx.send(PromptResult::Allow);
                        }
                    }
                    KeyCode::Char('s') => {
                        if let Some(perm) = self.perm_queue.pop_front() {
                            let tool = perm.tool_name.clone();
                            let _ = perm.resp_tx.send(PromptResult::AlwaysAllow);
                            let mut remaining = std::collections::VecDeque::new();
                            for p in self.perm_queue.drain(..) {
                                if p.tool_name == tool {
                                    let _ = p.resp_tx.send(PromptResult::Allow);
                                } else {
                                    remaining.push_back(p);
                                }
                            }
                            self.perm_queue = remaining;
                        }
                    }
                    KeyCode::Char('d') | KeyCode::Char('n') | KeyCode::Escape => {
                        if let Some(perm) = self.perm_queue.pop_front() {
                            let _ = perm.resp_tx.send(PromptResult::Deny);
                        }
                    }
                    KeyCode::Char('c') if key.modifiers.contains(Modifiers::CTRL) => {
                        for perm in self.perm_queue.drain(..) {
                            let _ = perm.resp_tx.send(PromptResult::Deny);
                        }
                        self.agent.abort();
                        self.is_busy = false;
                        if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                            editor.set_busy(false);
                        }
                        self.streaming = None;
                        self.active_tools.clear();
                        self.push_system_msg("^C (aborted)");
                        self.sync_sidebar();
                    }
                    _ => {}
                }
            }
            return None;
        }

        // 2b. Model picker popup — modal, intercepts all input except quit keys
        if self.picker.open {
            match &msg {
                Msg::KeyPress(key) => {
                    let is_ctrl = key.modifiers.contains(Modifiers::CTRL);
                    let is_quit =
                        is_ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d'));
                    if !is_quit {
                        let action = self.picker.handle_key(key, self.height);
                        return self.apply_picker_action(action);
                    }
                }
                Msg::Paste(text) => {
                    self.picker.handle_paste(text);
                    return None;
                }
                Msg::MouseClick(mouse) => {
                    let action =
                        self.picker
                            .handle_click(mouse.x, mouse.y, self.width, self.height);
                    return self.apply_picker_action(action);
                }
                Msg::MouseWheel(mouse) => {
                    if matches!(mouse.button, MouseButton::WheelUp | MouseButton::WheelDown) {
                        self.picker.handle_wheel(mouse.button);
                    }
                    return None;
                }
                Msg::MouseRelease(_) | Msg::MouseMotion(_) => return None,
                _ => {}
            }
        }

        // 2c. Slash-command menu navigator — while open, navigation keys are
        // intercepted here; typing keys pass through to the editor so they
        // filter the list, and the menu is re-synced after the scene update.
        if self.slash_menu.open && self.scene.focused() == Some("editor") {
            match &msg {
                Msg::KeyPress(key) => {
                    let action = self.slash_menu.handle_key(key);
                    if action != SlashMenuAction::Pass {
                        return self.apply_slash_menu_action(action);
                    }
                }
                Msg::MouseClick(mouse) => {
                    let editor_top = self.slash_menu_editor_top();
                    let action = self.slash_menu.handle_click(
                        mouse.x,
                        mouse.y,
                        self.width,
                        self.height,
                        editor_top,
                    );
                    match action {
                        SlashMenuAction::Pass => {
                            // Click outside the menu dismisses it and falls
                            // through so the click reaches its target pane.
                            self.slash_menu.close();
                        }
                        other => return self.apply_slash_menu_action(other),
                    }
                }
                Msg::MouseWheel(mouse)
                    if matches!(mouse.button, MouseButton::WheelUp | MouseButton::WheelDown) =>
                {
                    self.slash_menu.handle_wheel(mouse.button);
                    return None;
                }
                _ => {}
            }
        }

        // 3. Global keys — intercepted before Scene
        if let Msg::KeyPress(key) = &msg {
            // Reset ctrl-c counter on any non-ctrl-c key
            if !(key.code == KeyCode::Char('c') && key.modifiers.contains(Modifiers::CTRL)) {
                self.ctrl_c_count = 0;
            }

            match key.code {
                KeyCode::Char('c') if key.modifiers.contains(Modifiers::CTRL) => {
                    if self.is_busy {
                        self.agent.abort();
                        self.is_busy = false;
                        if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                            editor.set_busy(false);
                        }
                        self.streaming = None;
                        self.active_tools.clear();
                        self.push_system_msg("^C (aborted)");
                        self.sync_sidebar();
                    } else {
                        self.ctrl_c_count += 1;
                        if self.ctrl_c_count >= 2 {
                            return ruse::runtime::quit();
                        }
                        self.push_system_msg("^C (press again to exit)");
                    }
                    return None;
                }
                KeyCode::Char('d') if key.modifiers.contains(Modifiers::CTRL) => {
                    return ruse::runtime::quit();
                }
                KeyCode::Char('t') if key.modifiers.contains(Modifiers::CTRL) => {
                    self.cycle_thinking();
                    return None;
                }
                KeyCode::Tab => {
                    // Tab: slash completion (if editor focused + starts with '/') or focus cycling
                    let should_complete = self.scene.focused() == Some("editor")
                        && self
                            .scene
                            .pane_as::<EditorPane>("editor")
                            .map(|e| !e.is_busy() && e.value().starts_with('/'))
                            .unwrap_or(false);

                    if should_complete {
                        if let Some(editor) = self.scene.pane_as_mut::<EditorPane>("editor") {
                            editor.tab_complete();
                        }
                        return None;
                    }
                    return self.cycle_focus();
                }
                _ => {}
            }
        }

        // 4. WindowSize — recompute layout before scene gets the broadcast
        if let Msg::WindowSize { width, height } = &msg {
            self.width = *width as usize;
            self.height = *height as usize;
            self.is_compact = layout::is_compact(self.width, self.height);
            self.recompute_layout();
            // Fall through to scene.update() for broadcast to panes
        }

        // 5. Route to Scene — sends to focused pane (or broadcasts)
        let cmd = self.scene.update(&msg);

        // 5b. Recompute layout after editor input changes (content may wrap differently)
        if matches!(msg, Msg::KeyPress(_) | Msg::Paste(_)) && self.scene.focused() == Some("editor")
        {
            self.recompute_layout();
        }

        // 5c. Keep the slash menu synced with the editor: it opens only when
        // the prompt begins with `/` (no whitespace yet), never mid-prompt.
        if self.scene.focused() == Some("editor") {
            let editor_state = self
                .scene
                .pane_as::<EditorPane>("editor")
                .map(|e| (e.value(), e.is_busy()));
            if let Some((value, busy)) = editor_state {
                if busy {
                    self.slash_menu.close();
                } else {
                    self.slash_menu.sync(&value);
                }
            }
        } else {
            self.slash_menu.close();
        }

        // 6. Process pane actions
        let action_cmd = self.process_pane_actions();

        ruse::runtime::batch(vec![cmd, action_cmd])
    }

    fn view(&self) -> View {
        self.view_chat()
    }
}

// ---------------------------------------------------------------------------
// View rendering
// ---------------------------------------------------------------------------

impl ForgeModel {
    fn view_chat(&self) -> View {
        let lo = layout::compute_layout(
            self.width,
            self.height,
            self.is_compact,
            self.editor_lines(),
        );
        let h = self.height as u16;
        let chat_h = lo.chat_h as u16;
        let w = self.width as u16;

        // Get scene view — includes chat, sidebar (if visible), thread_modal (if open)
        let mut view = self.scene.view();

        // Bottom area: editor pane view (or permission prompt) + status bar
        let input_area = if let Some(perm) = self.perm_queue.front() {
            self.render_permission_prompt(perm, lo.chat_w)
        } else {
            self.scene
                .pane_as::<EditorPane>("editor")
                .map(|e| e.view())
                .unwrap_or_default()
        };

        let focus_hint = if self.picker.open {
            FocusHint::Picker
        } else if self.slash_menu.open && self.scene.focused() == Some("editor") {
            FocusHint::Slash
        } else if !self.perm_queue.is_empty() {
            FocusHint::Permission
        } else {
            match self.scene.focused() {
                Some("editor") => FocusHint::Editor,
                Some("chat") => FocusHint::Chat,
                Some("sidebar") => FocusHint::Sidebar,
                Some("thread_modal") => FocusHint::ThreadModal,
                _ => FocusHint::Editor,
            }
        };
        let status_bar = status::render_status_bar(self.width, focus_hint, self.warning.as_deref());

        let bottom = format!("{}\n{}", input_area, status_bar);
        let bottom_h = h.saturating_sub(chat_h);
        view.regions
            .push((Rect::new(0, chat_h, w, bottom_h), bottom));

        // Slash-command menu painted directly above the editor input area.
        if let Some(popup) = self.slash_menu.render(self.width, self.height, lo.chat_h) {
            view.regions.push(popup);
        }

        // Model/provider setup popup painted above everything else.
        if let Some(popup) = self.picker.render(self.width, self.height) {
            view.regions.push(popup);
        }

        view.with_alt_screen()
    }

    fn render_permission_prompt(&self, perm: &PendingPermission, chat_w: usize) -> String {
        let count_hint = if self.perm_queue.len() > 1 {
            format!(" (+{})", self.perm_queue.len() - 1)
        } else {
            String::new()
        };
        let header = format!(
            "{}  {} {}{}",
            theme::green_dark_style().render(&[theme::TOOL_PENDING]),
            theme::subtle_style().render(&[&perm.tool_name]),
            theme::half_muted_style().render(&[&perm.description]),
            theme::half_muted_style().render(&[&count_hint]),
        );
        let options = theme::half_muted_style().render(&["[a]llow  [s]ession  [d]eny"]);
        let box_content = format!("{}\n{}", header, options);
        Style::new()
            .border(ROUNDED_BORDER, &[true])
            .border_foreground(Color::parse(theme::GREEN_DARK))
            .padding(&[0, 1])
            .width(chat_w as u16)
            .render(&[&box_content])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_env::{Guard as EnvGuard, LOCK as ENV_LOCK};
    use crate::tui::model_picker::PickerStage;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: Modifiers::empty(),
            is_repeat: false,
        }
    }

    fn mock_agent(model: ai::types::Model) -> Arc<Agent> {
        Arc::new(Agent::new(agent::AgentOptions {
            initial_state: Some(agent::AgentStateInit {
                model: Some(model),
                system_prompt: Some(String::new()),
                thinking_level: Some(ThinkingLevel::Off),
                tools: Some(Vec::new()),
            }),
            convert_to_llm: None,
            transform_context: None,
            stream_fn: None,
            steering_mode: None,
            follow_up_mode: None,
            session_id: None,
            get_api_key: None,
            thinking_budgets: None,
            max_turns: None,
        }))
    }

    #[test]
    fn startup_popup_click_provider_enter_key_then_chat_is_ready() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = EnvGuard::new();
        ai::register_builtin_providers();

        let placeholder = ai::models::find_model("qwen/qwen4-35b-a3b").expect("catalog model");
        let agent = mock_agent((*placeholder).clone());
        let mut model = ForgeModel::new(
            Arc::clone(&agent),
            ForgeConfig {
                model_id: placeholder.id.clone(),
                context_window: placeholder.context_window,
                session_slot: Arc::new(Mutex::new(None)),
                session_manager: SessionManager::new(env.home().join("sessions")),
                skills: Vec::new(),
                permission_service: Arc::new(PermissionService::new(&HashMap::new(), true)),
                initial_messages: Vec::new(),
                needs_setup: true,
            },
        );
        let _ = model.init();

        // Popup is open on startup, above the chat, with mouse-clickable rows.
        assert!(model.picker.open);
        assert!(model.picker.required);
        assert_eq!(model.picker.stage, PickerStage::Providers);
        assert_eq!(model.picker.rows[0].provider, "nvidia");
        assert!(!model.picker.rows[0].configured);
        let view = model.view();
        let popup = view.regions.last().expect("popup region");
        assert!(popup.1.contains("choose a provider"), "popup: {}", popup.1);

        // Clicking the first unconfigured provider row opens inline key entry
        // and does not touch the editor underneath.
        let (mx, my, _, _) = model.picker.modal_dims(model.width, model.height);
        let click = Msg::MouseClick(MouseEvent {
            x: mx + 4,
            y: my + 4,
            button: MouseButton::Left,
            modifiers: Modifiers::empty(),
        });
        let _ = model.update(click);
        assert_eq!(model.picker.stage, PickerStage::ApiKey);
        assert_eq!(model.picker.key_provider.as_deref(), Some("nvidia"));
        assert_eq!(model.picker.key_env, "NVIDIA_API_KEY");

        for ch in "nvapi-flow-test".chars() {
            let _ = model.update(Msg::KeyPress(key(KeyCode::Char(ch))));
        }
        assert_eq!(model.picker.key_input, "nvapi-flow-test");
        assert_eq!(
            model.scene.pane_as::<EditorPane>("editor").unwrap().value(),
            "",
            "typing in the popup must not leak into the editor"
        );

        // Enter saves the key, closes the popup, applies the model and hands
        // focus back to the editor so the user can continue straight into chat.
        let _ = model.update(Msg::KeyPress(key(KeyCode::Enter)));
        assert!(!model.picker.open);
        assert_eq!(model.model_id, placeholder.id);
        assert_eq!(agent.with_state(|s| s.model.id.clone()), placeholder.id);
        assert_eq!(std::env::var("NVIDIA_API_KEY").unwrap(), "nvapi-flow-test");
        assert_eq!(model.scene.focused(), Some("editor"));
        assert!(crate::config::config_file_sets_model(
            &env.home().join(".forge").join("config.toml")
        ));
        let view = model.view();
        assert!(
            !view
                .regions
                .iter()
                .any(|(_, text)| text.contains("choose a provider")),
            "popup should be gone after setup"
        );

        for ch in "hi".chars() {
            let _ = model.update(Msg::KeyPress(key(KeyCode::Char(ch))));
        }
        assert_eq!(
            model.scene.pane_as::<EditorPane>("editor").unwrap().value(),
            "hi",
            "editor should accept chat input immediately after setup"
        );
    }

    // -----------------------------------------------------------------------
    // Slash-command menu navigator
    // -----------------------------------------------------------------------

    fn type_str(model: &mut ForgeModel, text: &str) {
        for ch in text.chars() {
            let _ = model.update(Msg::KeyPress(key(KeyCode::Char(ch))));
        }
    }

    fn tap_key(model: &mut ForgeModel, code: KeyCode) {
        let _ = model.update(Msg::KeyPress(key(code)));
    }

    fn editor_value(model: &ForgeModel) -> String {
        model
            .scene
            .pane_as::<EditorPane>("editor")
            .expect("editor pane")
            .value()
    }

    fn last_system_text(model: &ForgeModel) -> String {
        match model.messages.last().expect("a message") {
            ChatMessage::ToolCall(tc) => tc.header.clone(),
            _ => panic!("expected a system message"),
        }
    }

    fn test_model(env: &EnvGuard, persist: bool) -> (ForgeModel, Arc<Agent>) {
        ai::register_builtin_providers();
        let placeholder = ai::models::find_model("qwen/qwen4-35b-a3b").expect("catalog model");
        let agent = mock_agent((*placeholder).clone());
        let session_manager = SessionManager::new(env.home().join("sessions"));
        let slot = if persist {
            let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            let sf = session_manager.create(&cwd).expect("session create");
            Arc::new(Mutex::new(Some(Arc::new(sf))))
        } else {
            Arc::new(Mutex::new(None))
        };
        let model_id = placeholder.id.clone();
        let context_window = placeholder.context_window;
        let mut model = ForgeModel::new(
            Arc::clone(&agent),
            ForgeConfig {
                model_id,
                context_window,
                session_slot: slot,
                session_manager,
                skills: Vec::new(),
                permission_service: Arc::new(PermissionService::new(&HashMap::new(), true)),
                initial_messages: Vec::new(),
                needs_setup: false,
            },
        );
        let _ = model.init();
        (model, agent)
    }

    #[test]
    fn slash_menu_opens_only_when_prompt_starts_with_slash() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = EnvGuard::new();
        let (mut model, _agent) = test_model(&env, false);

        // `/` in the middle of a prompt must never open the menu.
        type_str(&mut model, "hi /");
        assert_eq!(editor_value(&model), "hi /");
        assert!(
            !model.slash_menu.open,
            "mid-prompt slash must not open menu"
        );

        // Clear the editor, then type `/` as the first character.
        for _ in 0..4 {
            tap_key(&mut model, KeyCode::Backspace);
        }
        assert_eq!(editor_value(&model), "");
        type_str(&mut model, "/");
        assert_eq!(editor_value(&model), "/");
        assert!(model.slash_menu.open, "leading slash must open the menu");
        let listed: Vec<&str> = model
            .slash_menu
            .filtered_items()
            .map(|i| i.command.as_str())
            .collect();
        assert_eq!(&listed[..3], &["/model", "/new", "/connect"]);
        assert!(listed.contains(&"/thinking"));
        assert!(listed.contains(&"/help"));

        // Status bar shows the navigator hints while the menu is open.
        let view = model.view();
        assert!(
            view.regions
                .iter()
                .any(|(_, text)| text.contains("↑/↓ navigate | enter run")),
            "status bar should show slash-menu hints"
        );

        // Typing filters the list; the menu stays open until a space.
        type_str(&mut model, "co");
        assert_eq!(editor_value(&model), "/co");
        let filtered: Vec<&str> = model
            .slash_menu
            .filtered_items()
            .map(|i| i.command.as_str())
            .collect();
        assert_eq!(filtered, vec!["/connect", "/compact"]);
        assert!(model.slash_menu.open);

        // Esc dismisses the menu but keeps the typed text in the editor.
        tap_key(&mut model, KeyCode::Escape);
        assert!(!model.slash_menu.open);
        assert_eq!(editor_value(&model), "/co");
        let view = model.view();
        assert!(
            !view
                .regions
                .iter()
                .any(|(_, text)| text.contains("↑/↓ navigate | enter run")),
            "navigator hints should clear once the menu closes"
        );

        // Clearing the leading slash while the menu is open closes it too.
        tap_key(&mut model, KeyCode::Backspace);
        tap_key(&mut model, KeyCode::Backspace);
        tap_key(&mut model, KeyCode::Backspace);
        assert_eq!(editor_value(&model), "");
        assert!(!model.slash_menu.open);

        // A newline in the prompt never opens the menu even if a line starts with `/`.
        type_str(&mut model, "hi");
        let shift_enter = KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::SHIFT,
            is_repeat: false,
        };
        let _ = model.update(Msg::KeyPress(shift_enter));
        type_str(&mut model, "/");
        assert_eq!(editor_value(&model), "hi\n/");
        assert!(!model.slash_menu.open);
    }

    #[test]
    fn slash_menu_enter_runs_connect_and_new_session() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = EnvGuard::new();
        std::env::set_var("NVIDIA_API_KEY", "nvapi-slash-menu-test");
        let (mut model, agent) = test_model(&env, true);
        let old_session_id = model
            .session_slot
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .id
            .clone();

        // `/connect` lists the connected provider, model, key status and session.
        type_str(&mut model, "/connect");
        assert!(model.slash_menu.open);
        assert_eq!(
            model.slash_menu.selected_item().map(|i| i.command.as_str()),
            Some("/connect")
        );
        tap_key(&mut model, KeyCode::Enter);
        let text = last_system_text(&model);
        assert!(text.contains("[connect]"), "{text}");
        assert!(text.contains("Provider : nvidia"), "{text}");
        assert!(text.contains("Model    : qwen/qwen4-35b-a3b"), "{text}");
        assert!(
            text.contains("API key  : configured (NVIDIA_API_KEY)"),
            "{text}"
        );
        assert!(text.contains(&old_session_id), "{text}");
        assert_eq!(editor_value(&model), "");
        assert!(!model.slash_menu.open);

        // `/new` clears the conversation, resets the agent, and starts a new file.
        assert!(!model.messages.is_empty());
        type_str(&mut model, "/new");
        assert_eq!(
            model.slash_menu.selected_item().map(|i| i.command.as_str()),
            Some("/new")
        );
        tap_key(&mut model, KeyCode::Enter);
        assert_eq!(model.messages.len(), 1);
        let notice = last_system_text(&model);
        assert!(notice.contains("[new session "), "{notice}");
        assert!(notice.contains("Conversation cleared"), "{notice}");
        assert!(agent.with_state(|s| s.messages.is_empty()));
        let new_session_id = model
            .session_slot
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .id
            .clone();
        assert_ne!(new_session_id, old_session_id);
        assert!(env
            .home()
            .join("sessions")
            .join(format!("{}.jsonl", new_session_id))
            .exists());
        assert_eq!(editor_value(&model), "");
        assert!(!model.slash_menu.open);
    }

    #[test]
    fn slash_menu_click_runs_row_and_outside_click_dismisses() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = EnvGuard::new();
        let (mut model, _agent) = test_model(&env, false);

        type_str(&mut model, "/");
        assert!(model.slash_menu.open);
        let editor_top = model.slash_menu_editor_top();
        let (mx, my, mw, mh) = model
            .slash_menu
            .modal_dims(model.width, model.height, editor_top);
        assert!(mx + mw <= model.width as u16);
        assert!(my + mh <= editor_top as u16);

        // Click outside the menu: dismisses it and falls through to the scene.
        let _ = model.update(Msg::MouseClick(MouseEvent {
            x: 0,
            y: 0,
            button: MouseButton::Left,
            modifiers: Modifiers::empty(),
        }));
        assert!(!model.slash_menu.open);
        assert_eq!(editor_value(&model), "/");

        // Refocus the editor and reopen the menu.
        model.scene.set_focus("editor");
        tap_key(&mut model, KeyCode::Backspace);
        type_str(&mut model, "/");
        assert!(model.slash_menu.open);
        let _ = model.update(Msg::MouseClick(MouseEvent {
            x: mx + 4,
            y: my + 3,
            button: MouseButton::Left,
            modifiers: Modifiers::empty(),
        }));
        assert!(!model.slash_menu.open);
        assert_eq!(editor_value(&model), "");
        assert_eq!(
            last_system_text(&model),
            "[new session] Conversation cleared"
        );
    }

    #[test]
    fn slash_menu_completes_argument_commands_into_editor() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let env = EnvGuard::new();
        let (mut model, _agent) = test_model(&env, false);

        // `/th` narrows to `/thinking`; Enter completes it with a trailing space.
        type_str(&mut model, "/th");
        assert!(model.slash_menu.open);
        assert_eq!(
            model.slash_menu.selected_item().map(|i| i.command.as_str()),
            Some("/thinking")
        );
        tap_key(&mut model, KeyCode::Enter);
        assert!(!model.slash_menu.open, "space ends filtering");
        assert_eq!(editor_value(&model), "/thinking ");

        // Typing the argument keeps the menu closed; Enter runs the command.
        type_str(&mut model, "high");
        assert_eq!(editor_value(&model), "/thinking high");
        assert!(!model.slash_menu.open);
        tap_key(&mut model, KeyCode::Enter);
        assert_eq!(editor_value(&model), "");
        assert!(matches!(model.thinking_level, ThinkingLevel::High));
        assert!(last_system_text(&model).contains("[thinking: high]"));

        // Tab also completes the highlighted command with `takes_args`.
        type_str(&mut model, "/re");
        assert_eq!(
            model.slash_menu.selected_item().map(|i| i.command.as_str()),
            Some("/resume")
        );
        tap_key(&mut model, KeyCode::Tab);
        assert!(!model.slash_menu.open);
        assert_eq!(editor_value(&model), "/resume ");

        // Arrow navigation + Run on an immediate command (`/help`).
        for _ in 0..30 {
            tap_key(&mut model, KeyCode::Backspace);
        }
        type_str(&mut model, "/he");
        assert_eq!(
            model.slash_menu.selected_item().map(|i| i.command.as_str()),
            Some("/help")
        );
        tap_key(&mut model, KeyCode::Enter);
        assert!(last_system_text(&model).contains("Commands:"));
        assert!(!model.slash_menu.open);
        assert_eq!(editor_value(&model), "");
    }
}
