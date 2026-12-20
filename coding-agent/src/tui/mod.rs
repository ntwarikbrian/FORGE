mod anim;
mod bridge;
mod chat;
mod dialog;
mod editor;
mod layout;
mod model;
mod model_picker;
mod msg;
mod panes;
mod sidebar;
mod slash_menu;
mod status;
mod theme;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use agent::types::{AgentEvent, AgentMessage};
use agent::Agent;
use anyhow::Result;
use ruse::prelude::*;

use crate::permissions::{PermissionService, PromptResult};
use crate::session::{SessionFile, SessionManager};
use crate::skills::Skill;
use model::{ForgeConfig, ForgeModel};
use msg::ForgeMsg;

/// Configuration passed from main.rs to run the TUI.
pub struct TuiRunConfig {
    pub model_id: String,
    pub context_window: u64,
    pub session_file: Option<Arc<SessionFile>>,
    pub session_manager: SessionManager,
    pub skills: Vec<Skill>,
    pub permission_service: Arc<PermissionService>,
    pub initial_messages: Vec<AgentMessage>,
    /// Show the model picker popup on startup (missing model or API key).
    pub needs_setup: bool,
}

/// Run the interactive TUI.
pub async fn run(agent: Arc<Agent>, config: TuiRunConfig) -> Result<()> {
    let session_slot: Arc<Mutex<Option<Arc<SessionFile>>>> =
        Arc::new(Mutex::new(config.session_file));
    let session_slot_for_save = Arc::clone(&session_slot);
    let permission_service = Arc::clone(&config.permission_service);

    let model = ForgeModel::new(
        Arc::clone(&agent),
        ForgeConfig {
            model_id: config.model_id,
            context_window: config.context_window,
            session_slot,
            session_manager: config.session_manager,
            skills: config.skills,
            permission_service: Arc::clone(&config.permission_service),
            initial_messages: config.initial_messages,
            needs_setup: config.needs_setup,
        },
    );

    let program = Program::new(model)
        .with_alt_screen()
        .with_mouse(MouseMode::CellMotion)
        .with_bracketed_paste()
        .with_kitty_keyboard();

    let (handle, fut) = program.run_with_handle();

    // Agent event bridge: subscribe to agent events and forward via ProgramHandle
    let handle_for_events = handle.clone();
    let _unsub = agent.subscribe(move |event| {
        // Side-effect: persist messages to the active session file. The slot is
        // shared with the model so `/new` redirects persistence to the new file.
        if let AgentEvent::MessageEnd { message, .. } = event {
            let active = session_slot_for_save
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().cloned());
            if let Some(ref sf) = active {
                let _ = sf.append(message);
            }
        }
        // Forward to TUI
        let _ = handle_for_events.send(Msg::custom(ForgeMsg::AgentEvent(event.clone())));
    });

    // Permission bridge: forward sync permission requests to TUI as async messages
    let (perm_req_tx, mut perm_req_rx) = tokio::sync::mpsc::unbounded_channel::<(
        String,
        String,
        std::sync::mpsc::Sender<PromptResult>,
    )>();
    let handle_for_perms = handle.clone();
    tokio::spawn(async move {
        while let Some((name, desc, resp_tx)) = perm_req_rx.recv().await {
            let _ = handle_for_perms.send(Msg::custom(ForgeMsg::PermissionRequest {
                tool_name: name,
                description: desc,
                resp_tx,
            }));
        }
    });

    // Shutdown flag — set when the TUI exits so blocking permission prompts can bail out.
    let shutdown = Arc::new(AtomicBool::new(false));

    // Set the permission prompt function that bridges sync agent thread -> async channel.
    //
    // CRITICAL: uses block_in_place so tokio can spawn replacement worker threads.
    // Without this, parallel tool calls (each blocking on permission) would starve
    // the tokio runtime and prevent the bridge task from forwarding permissions.
    let shutdown_for_perm = Arc::clone(&shutdown);
    let prompt_fn: crate::permissions::PromptFn = Arc::new(move |tool_name: &str, desc: &str| {
        if shutdown_for_perm.load(Ordering::Relaxed) {
            return PromptResult::Deny;
        }
        let (resp_tx, resp_rx) = std::sync::mpsc::channel();
        if perm_req_tx
            .send((tool_name.to_string(), desc.to_string(), resp_tx))
            .is_err()
        {
            return PromptResult::Deny;
        }
        let shutdown_ref = Arc::clone(&shutdown_for_perm);
        // block_in_place tells tokio this thread will block, allowing it to
        // compensate by spawning another worker thread for async tasks.
        tokio::task::block_in_place(move || loop {
            match resp_rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if shutdown_ref.load(Ordering::Relaxed) {
                        return PromptResult::Deny;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return PromptResult::Deny;
                }
            }
        })
    });
    permission_service.set_prompt_fn(prompt_fn);

    // Run the program
    fut.await.map_err(|e| anyhow::anyhow!("TUI error: {}", e))?;

    // Signal shutdown and abort the agent so spawned tasks can complete
    // and the tokio runtime can shut down cleanly.
    shutdown.store(true, Ordering::Relaxed);
    agent.abort();

    Ok(())
}
