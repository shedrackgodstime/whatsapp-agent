use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use tokio::sync::{Mutex, RwLock, broadcast};
use whatsapp_agent_agent::{AgentDecision, AgentError, AgentRunner, InboundEvent};
use whatsapp_agent_channel::{
    Channel, ChannelController, ChannelError, ChannelInbound, ChannelStatus, DeliveryConfirmation,
    DiscoveredRoom, JoinRoomRequest, JoinedRoom, LinkOptions,
};
use whatsapp_agent_core::{
    ChangeNotifier, ControlChangeEvent, ControlService, CoreError, InteractionMode, Room,
    ScheduleAttempt, TopicSelection,
};

/// Timing configuration for burst debouncing and human-like typing pacing.
#[derive(Debug, Clone, Copy)]
pub struct OrchestratorConfig {
    pub debounce_window: Duration,
    pub typing_delay: Duration,
    pub chunk_delay: Duration,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            debounce_window: Duration::from_millis(1500),
            typing_delay: Duration::from_millis(700),
            chunk_delay: Duration::from_millis(1500),
        }
    }
}

/// Outcome of submitting an inbound channel message to the orchestrator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    Buffered { room_id: String },
    DroppedUnregistered,
    DroppedInteractionDisabled,
    DroppedNoChannel,
    DroppedChannelDisabled,
    DroppedConfigUnavailable,
    ModeratedDeleted,
    ModerationDeleteFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    AcceptedByTransport,
    ServerAccepted,
    ServerRejected,
    Unconfirmed,
    Failed,
    PartiallyAccepted,
    NotSent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveryReport {
    pub status: DeliveryStatus,
    pub messages: Vec<DeliveryAttempt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveryAttempt {
    pub decision_index: usize,
    pub chunk_index: usize,
    pub message_id: Option<String>,
    pub confirmation: DeliveryConfirmation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl DeliveryReport {
    fn status_name(&self) -> &'static str {
        match self.status {
            DeliveryStatus::AcceptedByTransport => "accepted_by_transport",
            DeliveryStatus::ServerAccepted => "server_accepted",
            DeliveryStatus::ServerRejected => "server_rejected",
            DeliveryStatus::Unconfirmed => "unconfirmed",
            DeliveryStatus::Failed => "failed",
            DeliveryStatus::PartiallyAccepted => "partially_accepted",
            DeliveryStatus::NotSent => "not_sent",
        }
    }

    fn failure_detail(&self) -> Option<String> {
        self.detail.clone().or_else(|| {
            self.messages
                .iter()
                .find_map(|message| message.detail.clone())
        })
    }

    fn from_messages(messages: Vec<DeliveryAttempt>, detail: Option<String>) -> Self {
        let status = if messages.is_empty() {
            DeliveryStatus::NotSent
        } else {
            let successful = messages.iter().any(|message| {
                matches!(
                    message.confirmation,
                    DeliveryConfirmation::AcceptedByTransport
                        | DeliveryConfirmation::ServerAccepted
                )
            });
            let all_successful = messages.iter().all(|message| {
                matches!(
                    message.confirmation,
                    DeliveryConfirmation::AcceptedByTransport
                        | DeliveryConfirmation::ServerAccepted
                )
            });

            if all_successful {
                if messages
                    .iter()
                    .all(|message| message.confirmation == DeliveryConfirmation::ServerAccepted)
                {
                    DeliveryStatus::ServerAccepted
                } else {
                    DeliveryStatus::AcceptedByTransport
                }
            } else if successful {
                DeliveryStatus::PartiallyAccepted
            } else if messages
                .iter()
                .any(|message| message.confirmation == DeliveryConfirmation::ServerRejected)
            {
                DeliveryStatus::ServerRejected
            } else if messages
                .iter()
                .any(|message| message.confirmation == DeliveryConfirmation::Failed)
            {
                DeliveryStatus::Failed
            } else {
                DeliveryStatus::Unconfirmed
            }
        };

        Self {
            status,
            messages,
            detail,
        }
    }

    fn was_accepted(&self) -> bool {
        matches!(
            self.status,
            DeliveryStatus::AcceptedByTransport | DeliveryStatus::ServerAccepted
        )
    }

    fn has_any_accepted(&self) -> bool {
        self.messages.iter().any(|message| {
            matches!(
                message.confirmation,
                DeliveryConfirmation::AcceptedByTransport | DeliveryConfirmation::ServerAccepted
            )
        })
    }

    fn accepted_chunk_indices(&self, decision_index: usize) -> Vec<usize> {
        self.messages
            .iter()
            .filter(|message| {
                message.decision_index == decision_index
                    && matches!(
                        message.confirmation,
                        DeliveryConfirmation::AcceptedByTransport
                            | DeliveryConfirmation::ServerAccepted
                    )
            })
            .map(|message| message.chunk_index)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TutorialStartResult {
    #[serde(flatten)]
    pub decision: AgentDecision,
    pub delivery: DeliveryReport,
}

struct RoomBuffer {
    generation: u64,
    events: Vec<InboundEvent>,
}

/// Channel-agnostic runtime wiring `Channel` adapters <-> `ControlService` <-> `AgentRunner`.
pub struct Orchestrator {
    control: Arc<ControlService>,
    agent: Arc<AgentRunner>,
    channels: RwLock<HashMap<String, Arc<dyn Channel>>>,
    controllers: RwLock<HashMap<String, Arc<dyn ChannelController>>>,
    allowlist: RwLock<HashMap<(String, String), Room>>,
    buffers: Mutex<HashMap<String, RoomBuffer>>,
    room_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    explicitly_unlinked: RwLock<HashSet<String>>,
    channel_debounce_windows: RwLock<HashMap<String, Duration>>,
    config: OrchestratorConfig,
}

impl Orchestrator {
    pub fn new(
        control: Arc<ControlService>,
        agent: Arc<AgentRunner>,
        config: OrchestratorConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            control,
            agent,
            channels: RwLock::new(HashMap::new()),
            controllers: RwLock::new(HashMap::new()),
            allowlist: RwLock::new(HashMap::new()),
            buffers: Mutex::new(HashMap::new()),
            room_locks: Mutex::new(HashMap::new()),
            explicitly_unlinked: RwLock::new(HashSet::new()),
            channel_debounce_windows: RwLock::new(HashMap::new()),
            config,
        })
    }

    /// Applies a channel's debounce setting to future inbound message bursts.
    pub async fn set_channel_debounce_ms(&self, channel: &str, debounce_ms: u64) {
        self.channel_debounce_windows
            .write()
            .await
            .insert(channel.to_string(), Duration::from_millis(debounce_ms));
    }

    async fn room_lock(&self, room_id: &str) -> Arc<Mutex<()>> {
        let mut guard = self.room_locks.lock().await;
        guard
            .entry(room_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Registers a concrete `Channel` adapter (e.g. `"whatsapp"`).
    pub async fn register_channel(&self, channel: Arc<dyn Channel>) {
        let id = channel.channel_id().to_string();
        self.channels.write().await.insert(id, channel);
    }

    /// Registers a `ChannelController` for API-driven link/unlink/discover/join lifecycle.
    pub async fn register_controller(&self, controller: Arc<dyn ChannelController>) {
        let id = controller.channel_id().to_string();
        self.controllers.write().await.insert(id, controller);
    }

    /// Unlinks and removes a channel/controller pair from the orchestrator.
    pub async fn unregister_channel(&self, channel_id: &str) {
        if let Some(ctrl) = self.controllers.write().await.remove(channel_id) {
            let _ = ctrl.unlink().await;
        }
        self.channels.write().await.remove(channel_id);
        self.explicitly_unlinked.write().await.remove(channel_id);
    }

    pub async fn list_channel_statuses(&self) -> Vec<(String, ChannelStatus)> {
        let controllers: Vec<(String, Arc<dyn ChannelController>)> = {
            let guard = self.controllers.read().await;
            guard.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut out = Vec::with_capacity(controllers.len());
        for (id, ctrl) in controllers {
            out.push((id, ctrl.status().await));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub async fn channel_status(&self, channel: &str) -> Result<ChannelStatus, ChannelError> {
        let ctrl = self.get_controller(channel).await?;
        Ok(ctrl.status().await)
    }

    pub async fn subscribe_channel_status(
        &self,
        channel: &str,
    ) -> Result<(ChannelStatus, broadcast::Receiver<ChannelStatus>), ChannelError> {
        let ctrl = self.get_controller(channel).await?;
        let current = ctrl.status().await;
        let rx = ctrl.subscribe_status().await;
        Ok((current, rx))
    }

    pub async fn link_channel(&self, channel: &str) -> Result<ChannelStatus, ChannelError> {
        self.link_channel_with_options(channel, LinkOptions::default())
            .await
    }

    pub async fn link_channel_with_options(
        &self,
        channel: &str,
        options: LinkOptions,
    ) -> Result<ChannelStatus, ChannelError> {
        self.explicitly_unlinked.write().await.remove(channel);
        let ctrl = self.get_controller(channel).await?;
        let status = ctrl.link_with_options(options).await?;
        if matches!(status, ChannelStatus::Connected { .. })
            && let Ok(mut cfg) = self.control.get_channel_config(channel).await
            && !cfg.auto_connect
        {
            cfg.auto_connect = true;
            let _ = self.control.set_channel_config(cfg).await;
        }
        Ok(status)
    }

    pub async fn unlink_channel(&self, channel: &str) -> Result<(), ChannelError> {
        self.explicitly_unlinked
            .write()
            .await
            .insert(channel.to_string());
        let ctrl = self.get_controller(channel).await?;
        let res = ctrl.unlink().await;
        if let Ok(mut cfg) = self.control.get_channel_config(channel).await
            && cfg.auto_connect
        {
            cfg.auto_connect = false;
            let _ = self.control.set_channel_config(cfg).await;
        }
        res
    }

    pub async fn discover_rooms(&self, channel: &str) -> Result<Vec<DiscoveredRoom>, ChannelError> {
        let ctrl = self.get_controller(channel).await?;
        ctrl.discover_rooms().await
    }

    pub async fn join_room(
        &self,
        channel: &str,
        req: JoinRoomRequest,
    ) -> Result<JoinedRoom, ChannelError> {
        let ctrl = self.get_controller(channel).await?;
        ctrl.join_room(req).await
    }

    pub async fn request_room_history(
        &self,
        channel: &str,
        external_room_id: &str,
        oldest_msg_id: &str,
        oldest_msg_from_me: bool,
        oldest_msg_timestamp_ms: i64,
        count: u32,
    ) -> Result<String, ChannelError> {
        let ctrl = self.get_controller(channel).await?;
        ctrl.request_room_history(
            external_room_id,
            oldest_msg_id,
            oldest_msg_from_me,
            oldest_msg_timestamp_ms,
            count,
        )
        .await
    }

    /// Proactively starts a tutorial in a registered room and delivers the lesson to its channel.
    pub async fn start_tutorial(
        &self,
        room_id: &str,
        topic_id: &str,
    ) -> Result<TutorialStartResult, AgentError> {
        self.start_tutorial_with_model(room_id, topic_id, None)
            .await
    }

    /// Proactively starts a tutorial with an optional `model_id` override.
    pub async fn start_tutorial_with_model(
        &self,
        room_id: &str,
        topic_id: &str,
        model_id_override: Option<&str>,
    ) -> Result<TutorialStartResult, AgentError> {
        self.start_tutorial_with_selection(room_id, topic_id, None, model_id_override)
            .await
    }

    pub async fn start_tutorial_with_selection(
        &self,
        room_id: &str,
        topic_id: &str,
        topic_selection: Option<&TopicSelection>,
        model_id_override: Option<&str>,
    ) -> Result<TutorialStartResult, AgentError> {
        let room = self
            .control
            .list_rooms()
            .await?
            .into_iter()
            .find(|r| r.id == room_id)
            .ok_or_else(|| AgentError::RoomNotFound(room_id.to_string()))?;
        let channel_config = self
            .control
            .get_channel_config(&room.channel)
            .await
            .map_err(AgentError::from)?;
        if !channel_config.enabled {
            return Err(AgentError::ChannelDisabled(room.channel));
        }

        let room_mutex = self.room_lock(&room.id).await;
        let _room_guard = room_mutex.lock().await;
        let previous_session = self.agent.room_session(room_id).await?;
        let typing_guard = self.spawn_typing_indicator(&room).await;
        let typing_active = typing_guard.is_some();
        let res = self
            .agent
            .generate_tutorial_with_selection(room_id, topic_id, topic_selection, model_id_override)
            .await;
        if let Some(handle) = typing_guard {
            handle.abort();
        }
        let decision = match res {
            Ok(d) => d,
            Err(err) => {
                self.stop_typing(&room).await;
                return Err(err);
            }
        };
        if !matches!(decision, AgentDecision::Reply { .. }) {
            self.stop_typing(&room).await;
        }
        let delivery = self
            .deliver_decisions_with_typing(&room, vec![decision.clone()], typing_active)
            .await;
        if delivery.has_any_accepted() {
            let accepted_chunks = delivery
                .accepted_chunk_indices(0)
                .into_iter()
                .filter_map(|index| match &decision {
                    AgentDecision::Reply { chunks, .. } => chunks.get(index).cloned(),
                    _ => None,
                })
                .collect::<Vec<_>>();
            self.agent
                .record_tutorial_delivery(room_id, &accepted_chunks)
                .await?;
        } else {
            self.agent
                .restore_room_session(room_id, previous_session)
                .await?;
        }
        Ok(TutorialStartResult { decision, delivery })
    }

    /// Checks all enabled schedules and triggers any whose `next_run_epoch_ms <= now_ms`.
    pub async fn run_due_schedules_once(&self, now_ms: i64) -> Result<usize, CoreError> {
        let schedules = self.control.list_schedules().await?;
        let rooms = self.control.list_rooms().await?;
        let mut ran = 0;

        for mut sched in schedules {
            if !sched.enabled || sched.next_run_epoch_ms > now_ms {
                continue;
            }
            let Some(room) = rooms.iter().find(|r| r.id == sched.room_id && r.enabled) else {
                continue;
            };
            let channel_config = self.control.get_channel_config(&room.channel).await?;
            if !channel_config.enabled {
                tracing::debug!(
                    schedule = %sched.id,
                    channel = %room.channel,
                    "deferring due schedule because channel processing is disabled"
                );
                continue;
            }
            // If a live controller is registered for this channel, wait until it is Connected
            // (e.g. during the first few seconds of server startup) instead of failing & losing a run.
            if let Ok(status) = self.channel_status(&room.channel).await
                && !matches!(status, ChannelStatus::Connected { .. })
            {
                tracing::debug!(
                    schedule = %sched.id,
                    channel = %room.channel,
                    "deferring due schedule until channel is connected"
                );
                continue;
            }

            tracing::info!(
                schedule = %sched.id,
                room = %sched.room_id,
                topic = %sched.topic_ref,
                runs_completed = sched.runs_completed,
                max_runs = ?sched.max_runs,
                "firing scheduled tutorial"
            );
            let interval_ms = (sched.interval_minutes as i64).saturating_mul(60_000);
            let schedule_id = sched.id.clone();
            sched.last_attempt_epoch_ms = Some(now_ms);
            match self
                .start_tutorial_with_selection(
                    &sched.room_id,
                    &sched.topic_ref,
                    sched.topic_selection.as_ref(),
                    sched.model_id.as_deref(),
                )
                .await
            {
                Ok(result) if result.delivery.was_accepted() => {
                    sched.last_delivery_status = Some(result.delivery.status_name().to_string());
                    sched.last_delivery_detail = result.delivery.failure_detail();
                    sched.runs_completed = sched.runs_completed.saturating_add(1);
                    if sched
                        .max_runs
                        .is_some_and(|max| sched.runs_completed >= max)
                    {
                        sched.enabled = false;
                    }
                    ran += 1;
                }
                Ok(result) => {
                    sched.last_delivery_status = Some(result.delivery.status_name().to_string());
                    sched.last_delivery_detail = result.delivery.failure_detail();
                    tracing::error!(
                        schedule = %sched.id,
                        status = ?result.delivery.status,
                        "scheduled tutorial delivery was not accepted"
                    );
                }
                Err(err) => {
                    sched.last_delivery_status = Some("generation_failed".to_string());
                    sched.last_delivery_detail = Some(err.to_string());
                    tracing::error!(schedule = %sched.id, %err, "scheduled tutorial failed");
                }
            }
            let delivery_status = sched.last_delivery_status.clone().ok_or_else(|| {
                CoreError::Storage(format!(
                    "schedule '{}' attempt completed without a delivery status",
                    sched.id
                ))
            })?;
            sched.attempt_history.push(ScheduleAttempt {
                attempted_at_epoch_ms: now_ms,
                delivery_status,
                delivery_detail: sched.last_delivery_detail.clone(),
            });
            const MAX_SCHEDULE_ATTEMPTS: usize = 50;
            if sched.attempt_history.len() > MAX_SCHEDULE_ATTEMPTS {
                let remove_count = sched.attempt_history.len() - MAX_SCHEDULE_ATTEMPTS;
                sched.attempt_history.drain(..remove_count);
            }
            sched.next_run_epoch_ms = now_ms.saturating_add(interval_ms);
            self.control.upsert_schedule(sched).await?;
            tracing::debug!(schedule = %schedule_id, "recorded scheduled tutorial attempt");
        }
        Ok(ran)
    }

    /// Spawns a background loop polling for due tutorial schedules.
    pub fn spawn_scheduler(
        self: &Arc<Self>,
        poll_interval: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(poll_interval);
            loop {
                ticker.tick().await;
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if let Err(err) = this.run_due_schedules_once(now_ms).await {
                    tracing::warn!(%err, "scheduler tick failed");
                }
            }
        })
    }

    /// Replays unanswered trailing student messages (within the last 24h) for enabled rooms
    /// on `channel_id`.
    pub async fn catch_up_pending_rooms(&self, channel_id: &str) {
        const MAX_CATCHUP_AGE_MS: i64 = 24 * 60 * 60 * 1000;
        let Ok(rooms) = self.control.list_rooms().await else {
            return;
        };
        for room in rooms {
            if !room.enabled || room.channel != channel_id {
                continue;
            }
            match self.control.get_channel_config(channel_id).await {
                Ok(config) if config.enabled => {}
                Ok(_) => {
                    tracing::debug!(
                        channel = %channel_id,
                        room_id = %room.id,
                        "skipping catch-up because channel processing is disabled"
                    );
                    continue;
                }
                Err(error) => {
                    tracing::error!(
                        channel = %channel_id,
                        room_id = %room.id,
                        %error,
                        "skipping catch-up because channel config is unavailable"
                    );
                    continue;
                }
            }
            let room_mutex = self.room_lock(&room.id).await;
            let _room_guard = room_mutex.lock().await;
            match self.agent.catch_up_room(&room.id, MAX_CATCHUP_AGE_MS).await {
                Ok(decisions) => self.deliver_decisions(&room, decisions).await,
                Err(err) => {
                    tracing::warn!(room_id = %room.id, %err, "catch-up failed for room");
                }
            }
        }
    }

    /// Background watchdog that auto-reconnects unexpectedly disconnected channels when
    /// `auto_connect` is enabled (with exponential backoff), and runs startup catch-up once connected.
    pub fn spawn_channel_watchdog(
        self: &Arc<Self>,
        interval: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            let mut caught_up: HashSet<String> = HashSet::new();
            let mut backoff_ticks: HashMap<String, u32> = HashMap::new();
            let mut skipped_ticks: HashMap<String, u32> = HashMap::new();
            loop {
                ticker.tick().await;
                let statuses = this.list_channel_statuses().await;
                for (channel_id, status) in statuses {
                    match status {
                        ChannelStatus::Connected { .. } => {
                            backoff_ticks.remove(&channel_id);
                            skipped_ticks.remove(&channel_id);
                            if caught_up.insert(channel_id.clone()) {
                                if let Ok(mut cfg) =
                                    this.control.get_channel_config(&channel_id).await
                                    && !cfg.auto_connect
                                {
                                    cfg.auto_connect = true;
                                    let _ = this.control.set_channel_config(cfg).await;
                                }
                                this.catch_up_pending_rooms(&channel_id).await;
                            }
                        }
                        ChannelStatus::Disconnected => {
                            let unlinked =
                                this.explicitly_unlinked.read().await.contains(&channel_id);
                            if unlinked {
                                continue;
                            }
                            if let Ok(cfg) = this.control.get_channel_config(&channel_id).await
                                && cfg.enabled
                                && cfg.auto_connect
                            {
                                let wait_needed =
                                    backoff_ticks.get(&channel_id).copied().unwrap_or(0);
                                let waited = skipped_ticks.entry(channel_id.clone()).or_insert(0);
                                if *waited < wait_needed {
                                    *waited += 1;
                                    continue;
                                }
                                *waited = 0;

                                tracing::info!(channel = %channel_id, "channel disconnected unexpectedly; attempting auto-reconnect");
                                if let Err(err) = this.link_channel(&channel_id).await {
                                    let next_wait = match wait_needed {
                                        0 => 1,
                                        1 => 2,
                                        2 => 4,
                                        _ => 8,
                                    };
                                    backoff_ticks.insert(channel_id.clone(), next_wait);
                                    tracing::warn!(channel = %channel_id, %err, "channel auto-reconnect failed");
                                }
                            }
                        }
                        ChannelStatus::Connecting
                        | ChannelStatus::PairingQr { .. }
                        | ChannelStatus::PairingCode { .. }
                        | ChannelStatus::Error { .. } => {}
                    }
                }
            }
        })
    }

    async fn get_controller(
        &self,
        channel: &str,
    ) -> Result<Arc<dyn ChannelController>, ChannelError> {
        self.controllers
            .read()
            .await
            .get(channel)
            .cloned()
            .ok_or_else(|| ChannelError::NotFound(channel.to_string()))
    }

    /// Refreshes the in-memory enabled-room allowlist from `ControlService`.
    pub async fn reload_rooms(&self) -> Result<(), CoreError> {
        let rooms = self.control.list_rooms().await?;
        let mut map = HashMap::new();
        for room in rooms {
            if room.enabled {
                map.insert((room.channel.clone(), room.external_id.clone()), room);
            }
        }
        *self.allowlist.write().await = map;
        tracing::debug!("orchestrator room allowlist reloaded");
        Ok(())
    }

    /// Accepts an inbound event from any `Channel`, enforcing the registered-rooms allowlist
    /// and debouncing rapid bursts per room.
    pub async fn ingest(self: &Arc<Self>, inbound: ChannelInbound) -> IngestOutcome {
        let room = {
            let guard = self.allowlist.read().await;
            guard
                .get(&(inbound.channel.clone(), inbound.external_room_id.clone()))
                .cloned()
        };

        let Some(room) = room else {
            tracing::info!(
                channel = %inbound.channel,
                external_room_id = %inbound.external_room_id,
                kind = ?inbound.room_kind,
                "ignoring message from unregistered or disabled room (register via `room add` to enable)"
            );
            return IngestOutcome::DroppedUnregistered;
        };

        if room.kind != inbound.room_kind {
            tracing::debug!(room_id = %room.id, "dropped message due to room kind mismatch");
            return IngestOutcome::DroppedUnregistered;
        }

        if !self.channels.read().await.contains_key(&room.channel) {
            tracing::warn!(channel = %room.channel, "no channel adapter registered");
            return IngestOutcome::DroppedNoChannel;
        }

        let channel_config = match self.control.get_channel_config(&room.channel).await {
            Ok(config) => config,
            Err(error) => {
                tracing::error!(
                    channel = %room.channel,
                    room_id = %room.id,
                    %error,
                    "could not load channel config; dropping inbound message safely"
                );
                return IngestOutcome::DroppedConfigUnavailable;
            }
        };
        if !channel_config.enabled {
            tracing::debug!(
                channel = %room.channel,
                room_id = %room.id,
                "dropping inbound message because channel processing is disabled"
            );
            return IngestOutcome::DroppedChannelDisabled;
        }

        if inbound.reaction.is_none() && !inbound.sender_is_admin {
            let has_sticker = inbound
                .attachments
                .iter()
                .any(|a| a.kind == whatsapp_agent_core::AttachmentKind::Sticker);
            let moderate_sticker =
                channel_config.moderation_delete_stickers && has_sticker;
            let moderate_link = channel_config.moderation_delete_links && inbound.has_link;
            let should_moderate = moderate_sticker || moderate_link;

            if should_moderate {
                match channel_config.moderation_mode {
                    whatsapp_agent_core::ModerationMode::Off => {}
                    whatsapp_agent_core::ModerationMode::LogOnly => {
                        tracing::info!(
                            room_id = %room.id,
                            sender = %inbound.sender_name,
                            has_sticker,
                            has_link = inbound.has_link,
                            "moderation log-only: message would be deleted"
                        );
                    }
                    whatsapp_agent_core::ModerationMode::Delete => {
                        let Some(external_message_id) = inbound.external_message_id.as_deref()
                        else {
                            tracing::warn!(
                                room_id = %room.id,
                                sender = %inbound.sender_name,
                                "moderation delete requested but inbound message has no ID"
                            );
                            return IngestOutcome::ModerationDeleteFailed;
                        };
                        let channel = self
                            .channels
                            .read()
                            .await
                            .get(&room.channel)
                            .cloned();
                        let Some(channel) = channel else {
                            tracing::error!(
                                channel = %room.channel,
                                "channel adapter disappeared during moderation"
                            );
                            return IngestOutcome::ModerationDeleteFailed;
                        };
                        match channel
                            .revoke_message(
                                &room.external_id,
                                external_message_id,
                                inbound.sender_id.as_deref(),
                            )
                            .await
                        {
                            Ok(()) => {
                                tracing::info!(
                                    room_id = %room.id,
                                    sender = %inbound.sender_name,
                                    has_sticker,
                                    has_link = inbound.has_link,
                                    "moderation: deleted message"
                                );
                                return IngestOutcome::ModeratedDeleted;
                            }
                            Err(error) => {
                                tracing::warn!(
                                    room_id = %room.id,
                                    sender = %inbound.sender_name,
                                    %error,
                                    "moderation: failed to delete message; skipping tutor processing"
                                );
                                return IngestOutcome::ModerationDeleteFailed;
                            }
                        }
                    }
                }
            }
        }

        match room.interaction_mode {
            InteractionMode::Interactive => {}
            InteractionMode::BroadcastOnly => {
                tracing::debug!(room_id = %room.id, "dropped inbound message (broadcast_only)");
                return IngestOutcome::DroppedInteractionDisabled;
            }
            InteractionMode::MentionsOnly => {
                if !inbound.is_bot_mentioned && inbound.reply_to.is_none() {
                    tracing::debug!(room_id = %room.id, "dropped inbound message (mentions_only)");
                    return IngestOutcome::DroppedInteractionDisabled;
                }
            }
        }

        let event = InboundEvent {
            room_id: room.id.clone(),
            sender_name: inbound.sender_name,
            sender_id: inbound.sender_id,
            sender_is_admin: inbound.sender_is_admin,
            content: inbound.content,
            external_message_id: inbound.external_message_id,
            reply_to: inbound.reply_to,
            reaction: inbound.reaction,
            is_bot_mentioned: inbound.is_bot_mentioned,
            attachments: inbound.attachments,
            has_link: inbound.has_link,
            timestamp_epoch_ms: inbound.timestamp_epoch_ms,
        };

        let gen_id = {
            let mut buffers = self.buffers.lock().await;
            let entry = buffers
                .entry(room.id.clone())
                .or_insert_with(|| RoomBuffer {
                    generation: 0,
                    events: Vec::new(),
                });
            entry.generation += 1;
            entry.events.push(event);
            entry.generation
        };

        let this = Arc::clone(self);
        let room_for_task = room.clone();
        let debounce_window = self
            .channel_debounce_windows
            .read()
            .await
            .get(&room.channel)
            .copied()
            .unwrap_or(self.config.debounce_window);
        tokio::spawn(async move {
            tokio::time::sleep(debounce_window).await;
            this.try_flush_room(&room_for_task, gen_id).await;
        });

        IngestOutcome::Buffered { room_id: room.id }
    }

    /// Persists a historical/inbound message without triggering agent replies.
    pub async fn ingest_history(self: &Arc<Self>, inbound: ChannelInbound) -> IngestOutcome {
        let room = {
            let guard = self.allowlist.read().await;
            guard
                .get(&(inbound.channel.clone(), inbound.external_room_id.clone()))
                .cloned()
        };

        let Some(room) = room else {
            return IngestOutcome::DroppedUnregistered;
        };
        if room.kind != inbound.room_kind || !room.enabled {
            return IngestOutcome::DroppedUnregistered;
        }

        let event = InboundEvent {
            room_id: room.id.clone(),
            sender_name: inbound.sender_name,
            sender_id: inbound.sender_id,
            sender_is_admin: inbound.sender_is_admin,
            content: inbound.content,
            external_message_id: inbound.external_message_id,
            reply_to: inbound.reply_to,
            reaction: inbound.reaction,
            is_bot_mentioned: inbound.is_bot_mentioned,
            attachments: inbound.attachments,
            has_link: inbound.has_link,
            timestamp_epoch_ms: inbound.timestamp_epoch_ms,
        };

        if let Err(err) = self.agent.persist_history_event(event).await {
            tracing::warn!(room_id = %room.id, %err, "failed to persist historical inbound message");
            return IngestOutcome::DroppedNoChannel;
        }

        IngestOutcome::Buffered { room_id: room.id }
    }

    async fn try_flush_room(&self, room: &Room, expected_gen: u64) {
        let events = {
            let mut buffers = self.buffers.lock().await;
            let Some(entry) = buffers.get(&room.id) else {
                return;
            };
            if entry.generation != expected_gen {
                // Newer messages arrived; a later timer will flush the combined burst.
                return;
            }
            buffers
                .remove(&room.id)
                .map(|b| b.events)
                .unwrap_or_default()
        };

        if events.is_empty() {
            return;
        }

        let room_mutex = self.room_lock(&room.id).await;
        let _room_guard = room_mutex.lock().await;

        let typing_guard = self.spawn_typing_indicator(room).await;
        let typing_active = typing_guard.is_some();
        let res = self.agent.handle_batch(events).await;
        if let Some(handle) = typing_guard {
            handle.abort();
        }

        let decisions = match res {
            Ok(decisions) => decisions,
            Err(err) => {
                self.stop_typing(room).await;
                tracing::error!(room_id = %room.id, %err, "agent batch failed");
                return;
            }
        };

        if !decisions
            .iter()
            .any(|d| matches!(d, AgentDecision::Reply { chunks, .. } if !chunks.is_empty()))
        {
            self.stop_typing(room).await;
        }

        let _ = self
            .deliver_decisions_with_typing(room, decisions, typing_active)
            .await;
    }

    async fn spawn_typing_indicator(&self, room: &Room) -> Option<tokio::task::JoinHandle<()>> {
        let channel = self.channels.read().await.get(&room.channel).cloned()?;
        let external_id = room.external_id.clone();
        Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(8));
            loop {
                ticker.tick().await;
                let _ = channel.set_typing(&external_id, true).await;
            }
        }))
    }

    async fn stop_typing(&self, room: &Room) {
        if let Some(channel) = self.channels.read().await.get(&room.channel).cloned() {
            let _ = channel.set_typing(&room.external_id, false).await;
        }
    }

    async fn deliver_decisions(&self, room: &Room, decisions: Vec<AgentDecision>) {
        let _ = self
            .deliver_decisions_with_typing(room, decisions, false)
            .await;
    }

    async fn deliver_decisions_with_typing(
        &self,
        room: &Room,
        decisions: Vec<AgentDecision>,
        typing_already_active: bool,
    ) -> DeliveryReport {
        let mut messages = Vec::new();
        let channel = self.channels.read().await.get(&room.channel).cloned();
        let Some(channel) = channel else {
            return DeliveryReport::from_messages(
                messages,
                Some("channel_not_registered".to_string()),
            );
        };

        let mut stop_after_current = false;
        for (decision_index, decision) in decisions.into_iter().enumerate() {
            if stop_after_current {
                break;
            }
            match decision {
                AgentDecision::Silent => {}
                AgentDecision::React {
                    target_message_id,
                    emoji,
                } => {
                    if let Err(err) = channel
                        .send_reaction(&room.external_id, &target_message_id, &emoji)
                        .await
                    {
                        tracing::error!(room_id = %room.id, %err, "failed to send reaction");
                    }
                }
                AgentDecision::Reply {
                    chunks,
                    reply_to_message_id,
                } => {
                    if chunks.is_empty() {
                        continue;
                    }
                    if !typing_already_active {
                        let _ = channel.set_typing(&room.external_id, true).await;
                    }
                    if !self.config.typing_delay.is_zero() {
                        tokio::time::sleep(self.config.typing_delay).await;
                    }

                    for (chunk_index, chunk) in chunks.iter().enumerate() {
                        let quote = if chunk_index == 0 {
                            reply_to_message_id.as_deref()
                        } else {
                            None
                        };
                        let receipt = match channel
                            .send_reply(&room.external_id, chunk, quote)
                            .await
                        {
                            Ok(receipt) => receipt,
                            Err(err) => {
                                tracing::error!(room_id = %room.id, %err, "send_reply failed; not retrying because delivery may be ambiguous");
                                messages.push(DeliveryAttempt {
                                    decision_index,
                                    chunk_index,
                                    message_id: None,
                                    confirmation: DeliveryConfirmation::Failed,
                                    detail: Some(err.to_string()),
                                });
                                stop_after_current = true;
                                break;
                            }
                        };
                        let should_stop = matches!(
                            receipt.confirmation,
                            DeliveryConfirmation::ServerRejected
                                | DeliveryConfirmation::Unconfirmed
                        );
                        messages.push(DeliveryAttempt {
                            decision_index,
                            chunk_index,
                            message_id: receipt.message_id,
                            confirmation: receipt.confirmation,
                            detail: receipt.detail,
                        });
                        if should_stop {
                            stop_after_current = true;
                            break;
                        }
                        if chunk_index + 1 < chunks.len() && !self.config.chunk_delay.is_zero() {
                            tokio::time::sleep(self.config.chunk_delay).await;
                        }
                    }

                    let _ = channel.set_typing(&room.external_id, false).await;
                }
            }
        }

        let detail = if messages.is_empty() {
            Some("no_reply_generated".to_string())
        } else {
            None
        };
        DeliveryReport::from_messages(messages, detail)
    }
}

/// `ChangeNotifier` adapter that hot-reloads the orchestrator's room allowlist on room updates.
pub struct OrchestratorReloadNotifier {
    orchestrator: std::sync::Weak<Orchestrator>,
}

impl OrchestratorReloadNotifier {
    pub fn new(orchestrator: &Arc<Orchestrator>) -> Self {
        Self {
            orchestrator: Arc::downgrade(orchestrator),
        }
    }
}

#[async_trait]
impl ChangeNotifier for OrchestratorReloadNotifier {
    async fn notify(&self, event: ControlChangeEvent) -> Result<(), CoreError> {
        if matches!(event, ControlChangeEvent::RoomsUpdated)
            && let Some(orch) = self.orchestrator.upgrade()
        {
            orch.reload_rooms().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;
    use whatsapp_agent_agent::AgentError;
    use whatsapp_agent_agent::llm::{LlmProvider, LlmRequest, LlmResponse, LlmToolCall};
    use whatsapp_agent_channel::{ChannelError, DeliveryConfirmation, DeliveryReceipt};
    use whatsapp_agent_core::RoomKind;
    use whatsapp_agent_store_sqlite::SqliteStore;

    use super::*;

    struct NoopNotifier;

    #[async_trait]
    impl ChangeNotifier for NoopNotifier {
        async fn notify(&self, _event: ControlChangeEvent) -> Result<(), CoreError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct MockChannel {
        replies: Mutex<Vec<(String, String, Option<String>)>>,
        reactions: Mutex<Vec<(String, String, String)>>,
        revokes: Mutex<Vec<(String, String, Option<String>)>>,
        typing_events: Mutex<Vec<bool>>,
        reply_confirmations: Mutex<std::collections::VecDeque<DeliveryConfirmation>>,
    }

    #[async_trait]
    impl Channel for MockChannel {
        fn channel_id(&self) -> &str {
            "whatsapp"
        }

        async fn send_reply(
            &self,
            external_room_id: &str,
            text: &str,
            reply_to_message_id: Option<&str>,
        ) -> Result<DeliveryReceipt, ChannelError> {
            let message_id = {
                let mut replies = self.replies.lock().await;
                replies.push((
                    external_room_id.to_string(),
                    text.to_string(),
                    reply_to_message_id.map(str::to_string),
                ));
                format!("mock-{}", replies.len())
            };
            let confirmation = self
                .reply_confirmations
                .lock()
                .await
                .pop_front()
                .unwrap_or(DeliveryConfirmation::ServerAccepted);
            Ok(DeliveryReceipt {
                message_id: Some(message_id),
                confirmation,
                detail: None,
            })
        }

        async fn send_reaction(
            &self,
            external_room_id: &str,
            target_message_id: &str,
            emoji: &str,
        ) -> Result<(), ChannelError> {
            self.reactions.lock().await.push((
                external_room_id.to_string(),
                target_message_id.to_string(),
                emoji.to_string(),
            ));
            Ok(())
        }

        async fn set_typing(
            &self,
            _external_room_id: &str,
            typing: bool,
        ) -> Result<(), ChannelError> {
            self.typing_events.lock().await.push(typing);
            Ok(())
        }

        async fn revoke_message(
            &self,
            external_room_id: &str,
            message_id: &str,
            sender_id: Option<&str>,
        ) -> Result<(), ChannelError> {
            self.revokes.lock().await.push((
                external_room_id.to_string(),
                message_id.to_string(),
                sender_id.map(str::to_string),
            ));
            Ok(())
        }
    }

    struct CountingLlm {
        calls: AtomicUsize,
    }

    struct TextLlm {
        text: String,
    }

    #[async_trait]
    impl LlmProvider for TextLlm {
        async fn complete(&self, _req: LlmRequest) -> Result<LlmResponse, AgentError> {
            Ok(LlmResponse {
                text: Some(self.text.clone()),
                tool_calls: vec![],
            })
        }
    }

    #[async_trait]
    impl LlmProvider for CountingLlm {
        async fn complete(&self, _req: LlmRequest) -> Result<LlmResponse, AgentError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(LlmResponse {
                text: None,
                tool_calls: vec![
                    LlmToolCall {
                        call_id: "c1".into(),
                        name: "react_to_message".into(),
                        arguments: json!({ "target_message_id": "m-1", "emoji": "✅" }),
                    },
                    LlmToolCall {
                        call_id: "c2".into(),
                        name: "reply_to_message".into(),
                        arguments: json!({
                            "target_message_id": "m-2",
                            "text": "Use v = u + at."
                        }),
                    },
                ],
            })
        }
    }

    fn inbound(ext_room: &str, kind: RoomKind, msg_id: &str, text: &str) -> ChannelInbound {
        ChannelInbound {
            channel: "whatsapp".into(),
            external_room_id: ext_room.into(),
            room_kind: kind,
            external_message_id: Some(msg_id.into()),
            sender_name: "Student".into(),
            sender_id: Some("student@s.whatsapp.net".into()),
            sender_is_admin: false,
            content: text.into(),
            reply_to: None,
            reaction: None,
            is_bot_mentioned: false,
            attachments: vec![],
            has_link: false,
            timestamp_epoch_ms: None,
        }
    }

    #[tokio::test]
    async fn moderation_config_deletes_non_admin_stickers_and_links() {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let control = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        control
            .upsert_room(Room {
                id: "jamb-sci".into(),
                channel: "whatsapp".into(),
                external_id: "123@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Sciences".into(),
                subject_track: Some("sciences".into()),
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();
        control
            .set_channel_config(whatsapp_agent_core::ChannelConfig {
                channel: "whatsapp".into(),
                enabled: true,
                auto_connect: false,
                debounce_ms: 1500,
                moderation_mode: whatsapp_agent_core::ModerationMode::Delete,
                moderation_delete_stickers: true,
                moderation_delete_links: true,
            })
            .await
            .unwrap();

        let agent = Arc::new(AgentRunner::new(
            control.clone(),
            store,
            Arc::new(CountingLlm {
                calls: AtomicUsize::new(0),
            }),
        ));
        let orch = Orchestrator::new(control.clone(), agent, OrchestratorConfig::default());
        orch.reload_rooms().await.unwrap();
        let channel = Arc::new(MockChannel::default());
        orch.register_channel(channel.clone()).await;

        let mut sticker = inbound("123@g.us", RoomKind::Group, "sticker-1", "");
        sticker.sender_id = Some("234@g.us".into());
        sticker.attachments.push(whatsapp_agent_core::Attachment {
            kind: whatsapp_agent_core::AttachmentKind::Sticker,
            caption: None,
            summary: None,
        });
        assert_eq!(
            orch.ingest(sticker).await,
            IngestOutcome::ModeratedDeleted
        );

        let mut link = inbound("123@g.us", RoomKind::Group, "link-1", "https://example.com");
        link.sender_id = Some("234@g.us".into());
        link.has_link = true;
        assert_eq!(orch.ingest(link).await, IngestOutcome::ModeratedDeleted);

        assert_eq!(
            channel.revokes.lock().await.as_slice(),
            &[
                (
                    "123@g.us".into(),
                    "sticker-1".into(),
                    Some("234@g.us".into())
                ),
                (
                    "123@g.us".into(),
                    "link-1".into(),
                    Some("234@g.us".into())
                )
            ]
        );

        let mut log_only = control.get_channel_config("whatsapp").await.unwrap();
        log_only.moderation_mode = whatsapp_agent_core::ModerationMode::LogOnly;
        control.set_channel_config(log_only).await.unwrap();
        let mut logged_link = inbound("123@g.us", RoomKind::Group, "link-2", "https://example.com");
        logged_link.sender_id = Some("234@g.us".into());
        logged_link.has_link = true;
        assert!(matches!(
            orch.ingest(logged_link).await,
            IngestOutcome::Buffered { .. }
        ));
        assert_eq!(channel.revokes.lock().await.len(), 2);

        let mut disabled = control.get_channel_config("whatsapp").await.unwrap();
        disabled.enabled = false;
        control.set_channel_config(disabled).await.unwrap();
        assert_eq!(
            orch.ingest(inbound("123@g.us", RoomKind::Group, "msg-disabled", "hello"))
                .await,
            IngestOutcome::DroppedChannelDisabled
        );
        assert!(matches!(
            orch.start_tutorial_with_model("jamb-sci", "Motion", None)
                .await,
            Err(AgentError::ChannelDisabled(_))
        ));
    }

    #[tokio::test]
    async fn drops_unregistered_and_debounces_burst_into_single_llm_call() {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let control = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        control
            .upsert_room(Room {
                id: "jamb-sci".into(),
                channel: "whatsapp".into(),
                external_id: "123@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Sciences".into(),
                subject_track: Some("sciences".into()),
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();

        let llm = Arc::new(CountingLlm {
            calls: AtomicUsize::new(0),
        });
        let agent = Arc::new(AgentRunner::new(control.clone(), store, llm.clone()));
        let orch = Orchestrator::new(
            control,
            agent,
            OrchestratorConfig {
                debounce_window: Duration::from_millis(30),
                typing_delay: Duration::ZERO,
                chunk_delay: Duration::ZERO,
            },
        );
        let channel = Arc::new(MockChannel::default());
        orch.register_channel(channel.clone()).await;
        orch.reload_rooms().await.unwrap();

        // Unregistered room & kind mismatch must be dropped immediately.
        assert_eq!(
            orch.ingest(inbound("unknown@g.us", RoomKind::Group, "x1", "hi"))
                .await,
            IngestOutcome::DroppedUnregistered
        );
        assert_eq!(
            orch.ingest(inbound("123@g.us", RoomKind::Channel, "x2", "hi"))
                .await,
            IngestOutcome::DroppedUnregistered
        );

        // Rapid burst of 5 messages in registered room -> debounced into 1 LLM call.
        for i in 1..=5 {
            let outcome = orch
                .ingest(inbound(
                    "123@g.us",
                    RoomKind::Group,
                    &format!("m-{i}"),
                    &format!("msg {i}"),
                ))
                .await;
            assert_eq!(
                outcome,
                IngestOutcome::Buffered {
                    room_id: "jamb-sci".into()
                }
            );
        }

        tokio::time::sleep(Duration::from_millis(100)).await;

        assert_eq!(llm.calls.load(Ordering::SeqCst), 1);
        assert_eq!(channel.reactions.lock().await.len(), 1);
        assert_eq!(channel.replies.lock().await.len(), 1);
        assert_eq!(
            channel.typing_events.lock().await.as_slice(),
            &[true, false]
        );
    }

    #[tokio::test]
    async fn due_schedule_fires_tutorial_and_advances_next_run() {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let control = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        control
            .upsert_room(Room {
                id: "jamb-sci".into(),
                channel: "whatsapp".into(),
                external_id: "123@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Sciences".into(),
                subject_track: Some("sciences".into()),
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();

        control
            .upsert_schedule(whatsapp_agent_core::Schedule {
                id: "daily-phy".into(),
                room_id: "jamb-sci".into(),
                topic_ref: "JAMB Physics: Motion".into(),
                interval_minutes: 60,
                next_run_epoch_ms: 1000,
                model_id: None,
                max_runs: None,
                runs_completed: 0,
                last_attempt_epoch_ms: None,
                last_delivery_status: None,
                last_delivery_detail: None,
                attempt_history: vec![],
                topic_selection: Some(TopicSelection::Catalog {
                    exam_code: "JAMB".into(),
                    subject_slug: "physics".into(),
                    topic_slug: "motion".into(),
                    subtopic_slug: Some("equations-of-motion".into()),
                }),
                enabled: true,
            })
            .await
            .unwrap();

        let llm = Arc::new(CountingLlm {
            calls: AtomicUsize::new(0),
        });
        let agent = Arc::new(AgentRunner::new(control.clone(), store, llm));
        let orch = Orchestrator::new(
            control.clone(),
            agent.clone(),
            OrchestratorConfig {
                debounce_window: Duration::from_millis(10),
                typing_delay: Duration::ZERO,
                chunk_delay: Duration::ZERO,
            },
        );
        let channel = Arc::new(MockChannel::default());
        orch.register_channel(channel.clone()).await;

        channel
            .reply_confirmations
            .lock()
            .await
            .push_back(DeliveryConfirmation::ServerRejected);
        let ran = orch.run_due_schedules_once(2000).await.unwrap();
        assert_eq!(ran, 0);
        assert_eq!(channel.replies.lock().await.len(), 1);
        let unchanged = control.list_schedules().await.unwrap();
        assert_eq!(unchanged[0].next_run_epoch_ms, 2000 + 60 * 60_000);
        assert_eq!(unchanged[0].runs_completed, 0);
        assert_eq!(
            unchanged[0].last_delivery_status.as_deref(),
            Some("server_rejected")
        );
        assert_eq!(unchanged[0].last_attempt_epoch_ms, Some(2000));
        assert_eq!(unchanged[0].attempt_history.len(), 1);
        assert_eq!(
            unchanged[0].attempt_history[0].delivery_status,
            "server_rejected"
        );
        assert_eq!(
            agent.room_session("jamb-sci").await.unwrap().unwrap().mode,
            whatsapp_agent_core::SessionMode::Idle
        );
        assert!(
            agent
                .recent_messages("jamb-sci", 20)
                .await
                .unwrap()
                .is_empty()
        );

        channel
            .reply_confirmations
            .lock()
            .await
            .push_back(DeliveryConfirmation::ServerAccepted);
        let ran = orch
            .run_due_schedules_once(2000 + 60 * 60_000)
            .await
            .unwrap();
        assert_eq!(ran, 1);
        assert_eq!(channel.replies.lock().await.len(), 2);

        let updated = control.list_schedules().await.unwrap();
        assert_eq!(updated[0].next_run_epoch_ms, 2000 + 2 * 60 * 60_000);
        assert_eq!(updated[0].runs_completed, 1);
        assert!(updated[0].enabled);
        assert_eq!(updated[0].attempt_history.len(), 2);
        assert_eq!(
            updated[0].attempt_history[1].delivery_status,
            "server_accepted"
        );
        assert_eq!(
            agent
                .room_session("jamb-sci")
                .await
                .unwrap()
                .unwrap()
                .topic_selection,
            updated[0].topic_selection
        );
        let history = agent.recent_messages("jamb-sci", 20).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].content, "Use v = u + at.");
    }

    #[tokio::test]
    async fn partially_accepted_tutorial_records_only_accepted_chunk_and_keeps_session() {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let control = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        control
            .upsert_room(Room {
                id: "jamb-sci".into(),
                channel: "whatsapp".into(),
                external_id: "123@g.us".into(),
                kind: RoomKind::Group,
                name: "JAMB Sciences".into(),
                subject_track: Some("sciences".into()),
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();

        let first_chunk = "A".repeat(400);
        let second_chunk = "B".repeat(400);
        let llm = Arc::new(TextLlm {
            text: format!("{first_chunk}\n\n{second_chunk}"),
        });
        let agent = Arc::new(AgentRunner::new(control.clone(), store, llm));
        let orch = Orchestrator::new(
            control,
            agent.clone(),
            OrchestratorConfig {
                debounce_window: Duration::ZERO,
                typing_delay: Duration::ZERO,
                chunk_delay: Duration::ZERO,
            },
        );
        let channel = Arc::new(MockChannel::default());
        channel.reply_confirmations.lock().await.extend([
            DeliveryConfirmation::ServerAccepted,
            DeliveryConfirmation::ServerRejected,
        ]);
        orch.register_channel(channel.clone()).await;

        let result = orch
            .start_tutorial_with_model("jamb-sci", "JAMB Physics: Motion", None)
            .await
            .unwrap();

        assert_eq!(result.delivery.status, DeliveryStatus::PartiallyAccepted);
        assert_eq!(result.delivery.messages.len(), 2);
        assert_eq!(result.delivery.messages[0].chunk_index, 0);
        assert_eq!(result.delivery.messages[1].chunk_index, 1);
        assert_eq!(result.delivery.accepted_chunk_indices(0), vec![0]);

        let history = agent.recent_messages("jamb-sci", 10).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].content, first_chunk);
        let session = agent.room_session("jamb-sci").await.unwrap().unwrap();
        assert_eq!(session.mode, whatsapp_agent_core::SessionMode::Tutorial);
        assert_eq!(
            session.active_topic_id.as_deref(),
            Some("JAMB Physics: Motion")
        );
        assert_eq!(channel.replies.lock().await.len(), 2);

        channel
            .reply_confirmations
            .lock()
            .await
            .push_back(DeliveryConfirmation::Unconfirmed);
        let unconfirmed = orch
            .start_tutorial_with_model("jamb-sci", "JAMB Physics: Motion", None)
            .await
            .unwrap();
        assert_eq!(unconfirmed.delivery.status, DeliveryStatus::Unconfirmed);
        assert_eq!(unconfirmed.delivery.messages.len(), 1);
        assert_eq!(channel.replies.lock().await.len(), 3);
        assert_eq!(
            agent.recent_messages("jamb-sci", 10).await.unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn broadcast_only_drops_inbound_and_one_time_schedule_disables_after_max_runs() {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let control = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        control
            .upsert_room(Room {
                id: "announce".into(),
                channel: "whatsapp".into(),
                external_id: "789@g.us".into(),
                kind: RoomKind::Group,
                name: "Announcements".into(),
                subject_track: None,
                interaction_mode: InteractionMode::BroadcastOnly,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();

        control
            .upsert_schedule(whatsapp_agent_core::Schedule {
                id: "one-off".into(),
                room_id: "announce".into(),
                topic_ref: "JAMB Physics: Optics".into(),
                interval_minutes: 60,
                next_run_epoch_ms: 1000,
                model_id: None,
                max_runs: Some(1),
                runs_completed: 0,
                last_attempt_epoch_ms: None,
                last_delivery_status: None,
                last_delivery_detail: None,
                attempt_history: vec![],
                topic_selection: None,
                enabled: true,
            })
            .await
            .unwrap();

        let llm = Arc::new(CountingLlm {
            calls: AtomicUsize::new(0),
        });
        let agent = Arc::new(AgentRunner::new(control.clone(), store, llm.clone()));
        let orch = Orchestrator::new(
            control.clone(),
            agent,
            OrchestratorConfig {
                debounce_window: Duration::from_millis(10),
                typing_delay: Duration::ZERO,
                chunk_delay: Duration::ZERO,
            },
        );
        let channel = Arc::new(MockChannel::default());
        orch.register_channel(channel.clone()).await;
        orch.reload_rooms().await.unwrap();

        let outcome = orch
            .ingest(inbound("789@g.us", RoomKind::Group, "m-1", "Hi"))
            .await;
        assert_eq!(outcome, IngestOutcome::DroppedInteractionDisabled);
        assert_eq!(llm.calls.load(Ordering::SeqCst), 0);

        let ran = orch.run_due_schedules_once(2000).await.unwrap();
        assert_eq!(ran, 1);
        assert_eq!(channel.replies.lock().await.len(), 1);

        let updated = control.list_schedules().await.unwrap();
        assert_eq!(updated[0].runs_completed, 1);
        assert!(!updated[0].enabled);
    }

    #[tokio::test]
    async fn moderates_link_and_sticker_messages_for_non_admins() {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let control = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        control
            .upsert_room(Room {
                id: "room-1".into(),
                channel: "whatsapp".into(),
                external_id: "123@g.us".into(),
                kind: RoomKind::Group,
                name: "Test".into(),
                subject_track: None,
                interaction_mode: InteractionMode::Interactive,
                model_id: None,
                custom_instructions: None,
                enabled: true,
            })
            .await
            .unwrap();
        control
            .set_channel_config(whatsapp_agent_core::ChannelConfig {
                channel: "whatsapp".into(),
                enabled: true,
                auto_connect: false,
                debounce_ms: 1500,
                moderation_mode: whatsapp_agent_core::ModerationMode::Delete,
                moderation_delete_stickers: true,
                moderation_delete_links: true,
            })
            .await
            .unwrap();

        let llm = Arc::new(CountingLlm {
            calls: AtomicUsize::new(0),
        });
        let agent = Arc::new(AgentRunner::new(control.clone(), store, llm.clone()));
        let orch = Orchestrator::new(
            control.clone(),
            agent,
            OrchestratorConfig {
                debounce_window: Duration::from_millis(10),
                typing_delay: Duration::ZERO,
                chunk_delay: Duration::ZERO,
            },
        );
        let channel = Arc::new(MockChannel::default());
        orch.register_channel(channel.clone()).await;
        orch.reload_rooms().await.unwrap();

        let mut link_msg = inbound("123@g.us", RoomKind::Group, "m-link", "check https://example.com");
        link_msg.has_link = true;
        let outcome = orch.ingest(link_msg).await;
        assert_eq!(outcome, IngestOutcome::ModeratedDeleted);

        let mut sticker_msg = inbound("123@g.us", RoomKind::Group, "m-sticker", "");
        sticker_msg.attachments.push(whatsapp_agent_core::Attachment {
            kind: whatsapp_agent_core::AttachmentKind::Sticker,
            caption: None,
            summary: None,
        });
        let outcome = orch.ingest(sticker_msg).await;
        assert_eq!(outcome, IngestOutcome::ModeratedDeleted);

        let mut admin_msg = inbound("123@g.us", RoomKind::Group, "m-admin", "https://ok.com");
        admin_msg.has_link = true;
        admin_msg.sender_is_admin = true;
        let outcome = orch.ingest(admin_msg).await;
        assert_eq!(outcome, IngestOutcome::Buffered { room_id: "room-1".into() });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let revokes = channel.revokes.lock().await.clone();
        assert_eq!(revokes.len(), 2);
        assert_eq!(revokes[0].1, "m-link");
        assert_eq!(revokes[1].1, "m-sticker");
        // Admin link message was not deleted; it went through normal flow.
    }
}
