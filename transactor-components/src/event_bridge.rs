use async_trait::async_trait;
use race_transactor_frames::{EventFrame, EventFrameKind};
use race_transactor_frames::{BridgeToParent, SignalFrame};
use std::collections::HashMap;
use tokio::sync::mpsc;
use tracing::{info, log::error, warn};

use super::{common::PipelinePorts, CloseReason, Component, ComponentEnv};
use crate::common::EventSubscriptions;

#[allow(dead_code)]
pub struct EventBridgeParentContext {
    /// The receiver to receive from sub games.
    rx: mpsc::Receiver<EventFrame>,
    /// The sender used to be cloned when launching sub games.
    sub_tx: mpsc::Sender<EventFrame>,
    signal_tx: mpsc::Sender<SignalFrame>,
}

#[derive(Clone, Debug)]
pub struct EventBridgeParent {}

pub struct EventBridgeChildContext {
    pub game_id: usize,
    tx: mpsc::Sender<EventFrame>,
    rx: mpsc::Receiver<EventFrame>,
}

pub struct EventBridgeChild {
    #[allow(unused)]
    pub game_id: usize,
}

struct ChildBridgeState {
    tx: mpsc::Sender<EventFrame>,
    ready: bool,
    pending_syncs: Vec<EventFrame>,
}

fn sub_sync_access_version(frame: &EventFrame) -> Option<u64> {
    match frame {
        EventFrame::SubSync { access_version, .. } => Some(*access_version),
        _ => None,
    }
}

impl EventBridgeParent {
    pub fn init(signal_tx: mpsc::Sender<SignalFrame>) -> (Self, EventBridgeParentContext) {
        let (mpsc_tx, mpsc_rx) = mpsc::channel(100);
        (
            Self {},
            EventBridgeParentContext {
                rx: mpsc_rx,
                sub_tx: mpsc_tx.clone(),
                signal_tx,
            },
        )
    }
}

impl EventBridgeParent {
    /// Read event from both the local event bus and the bridge.
    /// Return (true, event) when the event is from the bridge.
    /// Return None when bridge is closed.
    async fn read_event(
        ports: &mut PipelinePorts,
        rx: &mut mpsc::Receiver<EventFrame>,
    ) -> Option<(bool, EventFrame)> {
        tokio::select! {
            e = rx.recv() => {
                if let Some(e) = e {
                    Some((true, e))
                } else {
                    None
                }
            },
            e = ports.recv() => {
                if let Some(e) = e {
                    Some((false, e))
                } else {
                    None
                }
            },
        }
    }
}

#[async_trait]
impl Component<PipelinePorts, EventBridgeParentContext> for EventBridgeParent {
    fn name() -> &'static str {
        "Event Bridge (Parent)"
    }

    fn subscriptions(&self) -> EventSubscriptions {
        EventSubscriptions::empty()
            .include(EventFrameKind::LaunchSubGame)
            .include(EventFrameKind::SendBridgeEvent)
            .include(EventFrameKind::Sync)
    }

    async fn run(
        mut ports: PipelinePorts,
        mut ctx: EventBridgeParentContext,
        env: ComponentEnv,
    ) -> CloseReason {
        // We save the pending events here.
        let mut pending_events: Vec<(usize, EventFrame)> = Vec::with_capacity(30);

        // Parent -> child channels. A child is registered as soon as its
        // LaunchSubGame frame is processed, but it is not ready to receive
        // runtime events until it has recovered its game context.
        let mut children: HashMap<usize, ChildBridgeState> = HashMap::new();

        // Sync frames seen before the corresponding child was registered.
        let mut pending_syncs: Vec<EventFrame> = Vec::with_capacity(30);

        while let Some((from_bridge, event_frame)) = Self::read_event(&mut ports, &mut ctx.rx).await
        {
            if from_bridge {
                // Bridge parent receives event from bridge child
                match event_frame {
                    EventFrame::SendBridgeEvent {
                        from,
                        dest,
                        event,
                        versioned_data,
                    } => {
                        info!("{} Receives event: {}", env.log_prefix, event);
                        ports
                            .send(EventFrame::RecvBridgeEvent {
                                from,
                                dest,
                                event,
                                versioned_data,
                            })
                            .await;
                    }

                    EventFrame::SubGameReady { game_id, .. } => {
                        info!("{} Receives subgame ready: {}", env.log_prefix, game_id);
                        if let Some(child) = children.get_mut(&game_id) {
                            if !child.ready {
                                child.ready = true;
                                let syncs = std::mem::take(&mut child.pending_syncs);
                                for sync in syncs {
                                    info!("{} Send pending sync: {}", env.log_prefix, sync);
                                    if let Err(e) = child.tx.send(sync).await {
                                        error!("{} Failed to send: {}", env.log_prefix, e);
                                    }
                                }
                            }

                            let mut i = 0;
                            while i < pending_events.len() {
                                if pending_events[i].0 == game_id {
                                    let (_, event_frame) = pending_events.remove(i);
                                    info!("{} Send pending event: {}", env.log_prefix, event_frame);
                                    if let Err(e) = child.tx.send(event_frame).await {
                                        error!("{} Failed to send: {}", env.log_prefix, e);
                                    }
                                } else {
                                    i += 1;
                                }
                            }
                        }

                        ports.send(event_frame).await;
                    }

                    EventFrame::SubGameLaunched { game_id } => {
                        info!("{} Receives subgame launched: {}", env.log_prefix, game_id);

                        if let Some(child) = children.get_mut(&game_id) {
                            if !child.ready {
                                child.ready = true;
                                let syncs = std::mem::take(&mut child.pending_syncs);
                                for sync in syncs {
                                    info!("{} Send pending sync: {}", env.log_prefix, sync);
                                    if let Err(e) = child.tx.send(sync).await {
                                        error!("{} Failed to send: {}", env.log_prefix, e);
                                    }
                                }
                            }

                            let mut i = 0;
                            while i < pending_events.len() {
                                if pending_events[i].0 == game_id {
                                    let (_, event_frame) = pending_events.remove(i);
                                    info!("{} Send pending event: {}", env.log_prefix, event_frame);
                                    if let Err(e) = child.tx.send(event_frame).await {
                                        error!("{} Failed to send: {}", env.log_prefix, e);
                                    }
                                } else {
                                    i += 1;
                                }
                            }
                        }

                        ports.send(event_frame).await;
                    }

                    EventFrame::SubGameShutdown { game_id, .. } => {
                        info!("{} Receives subgame shutdown: {}", env.log_prefix, game_id);
                        children.remove(&game_id);
                        ports.send(event_frame).await;
                    }

                    _ => (),
                }
            } else {
                // Bridge parent receives event from event bus
                match event_frame {
                    EventFrame::LaunchSubGame { checkpoint } => {
                        let game_id = (*checkpoint).root_data().game_spec.game_id;
                        let checkpoint_access_version =
                            checkpoint.root_data().versions.access_version;
                        let (child_tx, child_rx) = mpsc::channel(100);

                        let pending_for_child = pending_syncs
                            .iter()
                            .filter_map(|sync| {
                                if let Some(av) = sub_sync_access_version(sync) {
                                    if av > checkpoint_access_version {
                                        return Some(sync.clone());
                                    }
                                }
                                None
                            })
                            .collect();

                        children.insert(
                            game_id,
                            ChildBridgeState {
                                tx: child_tx.clone(),
                                ready: false,
                                pending_syncs: pending_for_child,
                            },
                        );

                        let f = SignalFrame::LaunchSubGame {
                            checkpoint: *checkpoint,
                            bridge_to_parent: BridgeToParent {
                                rx_from_parent: child_rx,
                                tx_to_parent: ctx.sub_tx.clone(),
                            },
                        };
                        if let Err(e) = ctx.signal_tx.send(f).await {
                            error!("{} Failed to send: {}", env.log_prefix, e);
                        }
                    }
                    EventFrame::Shutdown => {
                        info!("{} Sends Shutdown", env.log_prefix);
                        for child in children.values() {
                            if let Err(e) = child.tx.send(EventFrame::Shutdown).await {
                                warn!("{} Failed to send: {}", env.log_prefix, e);
                            }
                        }
                        info!("{} Stopped", env.log_prefix);
                        break;
                    }
                    EventFrame::SendBridgeEvent { dest, .. } if dest != 0 => {
                        if let Some(child) = children.get(&dest) {
                            if child.ready {
                                info!("{} Sends event: {}", env.log_prefix, event_frame);
                                if let Err(e) = child.tx.send(event_frame).await {
                                    error!("{} Failed to send: {}", env.log_prefix, e);
                                }
                            } else {
                                info!("{} Defer event: {}", env.log_prefix, event_frame);
                                pending_events.push((dest, event_frame));
                            }
                        } else {
                            info!("{} Defer event: {}", env.log_prefix, event_frame);
                            pending_events.push((dest, event_frame));
                        }
                    }
                    EventFrame::Sync {
                        new_players,
                        new_servers,
                        transactor_addr,
                        access_version,
                        ..
                    } => {
                        let sub_sync = EventFrame::SubSync {
                            new_players,
                            new_servers,
                            transactor_addr,
                            access_version,
                        };

                        pending_syncs.push(sub_sync.clone());

                        for child in children.values_mut() {
                            if child.ready {
                                info!("{} Send sync: {}", env.log_prefix, sub_sync);
                                if let Err(e) = child.tx.send(sub_sync.clone()).await {
                                    error!("{} Failed to send: {}", env.log_prefix, e);
                                }
                            } else {
                                child.pending_syncs.push(sub_sync.clone());
                            }
                        }
                    }
                    _ => continue,
                }
            }
        }

        CloseReason::Complete
    }
}

impl EventBridgeChild {
    pub fn init(
        game_id: usize,
        bridge_to_parent: BridgeToParent,
    ) -> (EventBridgeChild, EventBridgeChildContext) {
        (
            EventBridgeChild {
                game_id: game_id.clone(),
            },
            EventBridgeChildContext {
                game_id,
                tx: bridge_to_parent.tx_to_parent,
                rx: bridge_to_parent.rx_from_parent,
            },
        )
    }

    /// Read event from both the local event bus and the bridge.
    /// Return (true, event) when the event is from the bridge.
    /// Return None when bridge is closed.
    async fn read_event(
        ports: &mut PipelinePorts,
        rx: &mut mpsc::Receiver<EventFrame>,
    ) -> Option<(bool, EventFrame)> {
        tokio::select! {
            e = rx.recv() => {
                e.map(|e| (true, e))
            },
            e = ports.recv() => {
                if let Some(e) = e {
                    Some((false, e))
                } else {
                    None
                }
            }
        }
    }
}

#[async_trait]
impl Component<PipelinePorts, EventBridgeChildContext> for EventBridgeChild {
    fn name() -> &'static str {
        "Event Bridge (Child)"
    }

    fn subscriptions(&self) -> EventSubscriptions {
        EventSubscriptions::empty()
            .include(EventFrameKind::SubGameReady)
            .include(EventFrameKind::SubGameLaunched)
            .include(EventFrameKind::SubGameShutdown)
            .include(EventFrameKind::SendBridgeEvent)
    }

    async fn run(
        mut ports: PipelinePorts,
        mut ctx: EventBridgeChildContext,
        env: ComponentEnv,
    ) -> CloseReason {
        while let Some((from_bridge, event_frame)) = Self::read_event(&mut ports, &mut ctx.rx).await
        {
            if from_bridge {
                // Bridge child receives event from event parent
                match event_frame {
                    EventFrame::Shutdown => {
                        info!("{} Stopped", env.log_prefix);
                        ports.send(event_frame).await;
                        break;
                    }
                    EventFrame::SubSync { .. } => {
                        info!("{} Receives {}", env.log_prefix, event_frame);
                        ports.send(event_frame).await;
                    }
                    EventFrame::SendBridgeEvent {
                        from,
                        dest,
                        event,
                        // access_version,
                        // settle_version,
                        versioned_data,
                    } if dest == ctx.game_id => {
                        info!("{} Receives {}", env.log_prefix, event);
                        ports
                            .send(EventFrame::RecvBridgeEvent {
                                from,
                                dest,
                                event,
                                // access_version,
                                // settle_version,
                                versioned_data,
                            })
                            .await;
                    }
                    _ => {}
                }
            } else {
                // Bridge child receives event from event bus
                match event_frame {
                    EventFrame::Shutdown => break,

                    EventFrame::SubGameReady { .. } => {
                        info!("{} Send SubGameReady to parent", env.log_prefix);
                        if let Err(e) = ctx.tx.send(event_frame).await {
                            error!("{} Failed to send: {}", env.log_prefix, e);
                        }
                    }

                    EventFrame::SubGameLaunched { .. } => {
                        info!("{} Send SubGameLaunched to parent", env.log_prefix);
                        if let Err(e) = ctx.tx.send(event_frame).await {
                            error!("{} Failed to send: {}", env.log_prefix, e);
                        }
                    }

                    EventFrame::SubGameShutdown { .. } => {
                        info!("{} Send SubGameShutdown to parent", env.log_prefix);
                        if let Err(e) = ctx.tx.send(event_frame).await {
                            error!("{} Failed to send: {}", env.log_prefix, e);
                        }
                    }

                    EventFrame::SendBridgeEvent { dest, .. } if dest != ctx.game_id => {
                        info!("{} Sends event: {}", env.log_prefix, event_frame);
                        if let Err(e) = ctx.tx.send(event_frame).await {
                            error!("{} Failed to send: {}", env.log_prefix, e);
                        }
                    }

                    _ => continue,
                }
            }
        }

        CloseReason::Complete
    }
}
