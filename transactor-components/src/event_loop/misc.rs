use std::{collections::VecDeque, time::Duration};

use race_core::context::GameContext;
use race_core::types::ClientMode;
use race_api::event::Event;
use tokio::select;
use tracing::info;

use race_transactor_frames::EventFrame;
use crate::{common::PipelinePorts, utils::current_timestamp};

fn is_sync_frame(frame: &EventFrame) -> bool {
    matches!(
        frame,
        EventFrame::InitState { .. }
            | EventFrame::RecoverCheckpointWithCredentials { .. }
            | EventFrame::SyncWithCredentials { .. }
            | EventFrame::SubSync { .. }
    )
}

pub fn log_execution_context(ctx: &GameContext, evt: &Event) {
    info!("Execution context");
    info!("===== State =====");
    info!("{:?}", ctx.get_handler_state_raw());
    info!("===== Event =====");
    info!("{:?}", evt);
    info!("=================");
}

/// Take the event from clients or the pending dispatched event.
/// Transactor retrieves events from both dispatching event and
/// ports, while Validator retrieves events from only ports.
pub async fn read_event(
    ports: &mut PipelinePorts,
    game_context: &mut GameContext,
    mode: ClientMode,
    pending_frames: &mut VecDeque<EventFrame>,
) -> Option<EventFrame> {
    let timestamp = current_timestamp();
    if mode != ClientMode::Transactor {
        if let Some(frame) = pending_frames.pop_front() {
            return Some(frame);
        }
        ports.recv().await
    } else if let Some(dispatch) = game_context.get_dispatch() {
        // If already passed
        if dispatch.timeout <= timestamp {
            while let Some(frame) = ports.try_recv() {
                pending_frames.push_back(frame);
            }
            if let Some(pos) = pending_frames.iter().position(is_sync_frame) {
                return pending_frames.remove(pos);
            }
            let event = dispatch.event.clone();
            return Some(EventFrame::HandleDispatchEvent { event, timestamp });
        }
        if let Some(frame) = pending_frames.pop_front() {
            return Some(frame);
        }
        let to = tokio::time::sleep(Duration::from_millis(dispatch.timeout - timestamp));
        select! {
            ef = ports.recv() => {
                ef
            }
            _ = to => {
                let event = dispatch.event.clone();
                let timestamp = dispatch.timeout;
                Some(EventFrame::HandleDispatchEvent { event, timestamp })
            }
        }
    } else {
        if let Some(frame) = pending_frames.pop_front() {
            return Some(frame);
        }
        ports.recv().await
    }
}
