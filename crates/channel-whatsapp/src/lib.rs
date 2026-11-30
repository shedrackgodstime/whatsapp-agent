use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use thiserror::Error;
use tokio::sync::{Notify, RwLock, broadcast};
use tokio::task::JoinHandle;
use whatsapp_agent_channel::{
    Channel, ChannelController, ChannelError, ChannelInbound, ChannelStatus, DeliveryConfirmation,
    DeliveryReceipt, DiscoveredRoom, JoinRoomRequest, JoinedRoom, LinkOptions,
};
use whatsapp_agent_core::{Attachment, AttachmentKind, QuotedMessage, ReactionEvent, RoomKind};
use whatsapp_agent_orchestrator::Orchestrator;
use whatsapp_rust::bot::Bot;
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::store::SqliteStore as WaSqliteStore;
use whatsapp_rust::types::events::{
    Event, EventHandler, EventInterest, EventKind, ServerAck, Subscription,
};
use whatsapp_rust::types::message::MessageInfo;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{Client, Jid, RevokeType};

#[derive(Debug, Error)]
pub enum WhatsAppError {
    #[error("whatsapp store error: {0}")]
    Store(String),

    #[error("whatsapp client error: {0}")]
    Client(String),
}

/// Maps a WhatsApp chat JID string to `RoomKind`, returning `None` for DMs (which are blocked).
pub fn classify_whatsapp_jid(jid: &str) -> Option<RoomKind> {
    if jid.ends_with("@g.us") {
        Some(RoomKind::Group)
    } else if jid.ends_with("@newsletter") {
        Some(RoomKind::Channel)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct QuotedContext {
    participant_jid: String,
    text: String,
}

type QuotedCache = Arc<RwLock<HashMap<String, QuotedContext>>>;

struct ServerAckForwarder {
    sender: broadcast::Sender<ServerAck>,
}

impl EventHandler for ServerAckForwarder {
    fn handle_event(&self, event: Arc<Event>) {
        if let Event::ServerAck(ack) = event.as_ref() {
            let _ = self.sender.send(ack.clone());
        }
    }

    fn interest(&self) -> EventInterest {
        EventInterest::of(&[EventKind::ServerAck])
    }
}

/// Thin `Channel` adapter backed by `whatsapp-rust`.
pub struct WhatsAppChannel {
    channel_id: String,
    client: Arc<Client>,
    quoted_cache: QuotedCache,
    server_acks: broadcast::Sender<ServerAck>,
    _ack_subscription: Option<Subscription>,
}

impl WhatsAppChannel {
    pub fn new(client: Arc<Client>) -> Self {
        let (server_acks, _) = broadcast::channel(256);
        let ack_subscription = client.subscribe(
            EventInterest::of(&[EventKind::ServerAck]),
            Arc::new(ServerAckForwarder {
                sender: server_acks.clone(),
            }),
        );
        Self::with_quoted_cache(
            "whatsapp".into(),
            client,
            Arc::new(RwLock::new(HashMap::new())),
            server_acks,
            Some(ack_subscription),
        )
    }

    fn with_quoted_cache(
        channel_id: String,
        client: Arc<Client>,
        quoted_cache: QuotedCache,
        server_acks: broadcast::Sender<ServerAck>,
        ack_subscription: Option<Subscription>,
    ) -> Self {
        Self {
            channel_id,
            client,
            quoted_cache,
            server_acks,
            _ack_subscription: ack_subscription,
        }
    }
}

#[async_trait]
impl Channel for WhatsAppChannel {
    fn channel_id(&self) -> &str {
        &self.channel_id
    }

    async fn send_reply(
        &self,
        external_room_id: &str,
        text: &str,
        reply_to_message_id: Option<&str>,
    ) -> Result<DeliveryReceipt, ChannelError> {
        let jid = Jid::from_str(external_room_id).map_err(|e| {
            ChannelError::SendFailed(format!("invalid jid '{external_room_id}': {e}"))
        })?;
        let mut ack_rx = self.server_acks.subscribe();

        let msg = match reply_to_message_id {
            Some(stanza_id) => {
                let cached = self.quoted_cache.read().await.get(stanza_id).cloned();
                let quoted_message = cached.as_ref().and_then(|q| {
                    if q.text.is_empty() {
                        None
                    } else {
                        let mut m = wa::Message::default();
                        m.conversation = Some(q.text.clone());
                        Some(m)
                    }
                });
                let mut ctx = wa::ContextInfo::default();
                ctx.stanza_id = Some(stanza_id.to_string());
                ctx.participant = cached.map(|q| q.participant_jid);
                ctx.quoted_message = quoted_message.into();

                let mut ext = wa::message::ExtendedTextMessage::default();
                ext.text = Some(text.to_string());
                ext.context_info = Some(ctx).into();

                let mut m = wa::Message::default();
                m.extended_text_message = Some(ext).into();
                m
            }
            None => {
                let mut m = wa::Message::default();
                m.conversation = Some(text.to_string());
                m
            }
        };

        let result = self
            .client
            .send_message(jid, msg)
            .await
            .map_err(|e| ChannelError::SendFailed(e.to_string()))?;
        let message_id = result.message_id.to_string();
        let confirmation = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match ack_rx.recv().await {
                    Ok(ack)
                        if ack.id == message_id
                            && ack.class.as_deref().is_none_or(|class| class == "message") =>
                    {
                        return if let Some(error) = ack.error {
                            (DeliveryConfirmation::ServerRejected, Some(error))
                        } else {
                            (DeliveryConfirmation::ServerAccepted, None)
                        };
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        return (
                            DeliveryConfirmation::Unconfirmed,
                            Some("server_ack_stream_closed".to_string()),
                        );
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            (
                DeliveryConfirmation::Unconfirmed,
                Some("server_ack_timeout".to_string()),
            )
        });

        Ok(DeliveryReceipt {
            message_id: Some(message_id),
            confirmation: confirmation.0,
            detail: confirmation.1,
        })
    }

    async fn send_reaction(
        &self,
        external_room_id: &str,
        target_message_id: &str,
        emoji: &str,
    ) -> Result<(), ChannelError> {
        let jid = Jid::from_str(external_room_id).map_err(|e| {
            ChannelError::SendFailed(format!("invalid jid '{external_room_id}': {e}"))
        })?;

        let mut key = wa::MessageKey::default();
        key.remote_jid = Some(external_room_id.to_string());
        key.from_me = Some(false);
        key.id = Some(target_message_id.to_string());

        self.client
            .send_reaction_raw(jid, key, emoji)
            .await
            .map_err(|e| ChannelError::SendFailed(e.to_string()))?;
        Ok(())
    }

    async fn set_typing(&self, external_room_id: &str, typing: bool) -> Result<(), ChannelError> {
        let Ok(jid) = Jid::from_str(external_room_id) else {
            return Ok(());
        };
        let res = if typing {
            self.client.chatstate().send_composing(&jid).await
        } else {
            self.client.chatstate().send_paused(&jid).await
        };
        if let Err(err) = res {
            tracing::debug!(%err, "failed to update whatsapp chatstate");
        }
        Ok(())
    }

    async fn revoke_message(
        &self,
        external_room_id: &str,
        message_id: &str,
        sender_id: Option<&str>,
    ) -> Result<(), ChannelError> {
        let chat_jid = Jid::from_str(external_room_id)
            .map_err(|e| ChannelError::InvalidRequest(format!("invalid room jid: {e}")))?;
        let sender = sender_id
            .ok_or_else(|| {
                ChannelError::InvalidRequest(
                    "sender_id is required to revoke another user's message".to_string(),
                )
            })?;
        let sender_jid = Jid::from_str(sender)
            .map_err(|e| ChannelError::InvalidRequest(format!("invalid sender jid: {e}")))?;

        self.client
            .revoke_message_raw(
                chat_jid,
                message_id.to_string(),
                RevokeType::Admin {
                    original_sender: sender_jid,
                },
            )
            .await
            .map_err(|e| ChannelError::SendFailed(format!("failed to revoke message: {e}")))?;
        Ok(())
    }
}

struct RuntimeState {
    status: ChannelStatus,
    client: Option<Arc<Client>>,
    task: Option<JoinHandle<()>>,
}

async fn set_startup_error_state(
    state: &RwLock<RuntimeState>,
    status_tx: &broadcast::Sender<ChannelStatus>,
    state_changed: &Notify,
    message: String,
) {
    let status = ChannelStatus::Error { message };
    state.write().await.status = status.clone();
    let _ = status_tx.send(status);
    state_changed.notify_waiters();
}

async fn session_store_open_error(
    error: impl std::fmt::Display,
    state: &RwLock<RuntimeState>,
    status_tx: &broadcast::Sender<ChannelStatus>,
    state_changed: &Notify,
) -> ChannelError {
    let message = format!("whatsapp store error: {error}");
    set_startup_error_state(state, status_tx, state_changed, message.clone()).await;
    ChannelError::SendFailed(message)
}

async fn open_session_store(
    session_db: &str,
    state: &RwLock<RuntimeState>,
    status_tx: &broadcast::Sender<ChannelStatus>,
    state_changed: &Notify,
) -> Result<WaSqliteStore, ChannelError> {
    match WaSqliteStore::open(session_db).await {
        Ok(backend) => Ok(backend),
        Err(error) => Err(session_store_open_error(error, state, status_tx, state_changed).await),
    }
}

const DISCOVER_CACHE_TTL: Duration = Duration::from_secs(60);

/// API-driven lifecycle manager for WhatsApp (link/QR, unlink, discover, join).
pub struct WhatsAppManager {
    channel_id: String,
    session_db: String,
    orchestrator: Arc<Orchestrator>,
    state: Arc<RwLock<RuntimeState>>,
    state_changed: Arc<Notify>,
    status_tx: broadcast::Sender<ChannelStatus>,
    discover_cache: RwLock<Option<(Instant, Vec<DiscoveredRoom>)>>,
}

impl WhatsAppManager {
    pub fn new(session_db: impl Into<String>, orchestrator: Arc<Orchestrator>) -> Arc<Self> {
        Self::new_with_id("whatsapp", session_db, orchestrator)
    }

    pub fn new_with_id(
        channel_id: impl Into<String>,
        session_db: impl Into<String>,
        orchestrator: Arc<Orchestrator>,
    ) -> Arc<Self> {
        let (status_tx, _) = broadcast::channel(32);
        Arc::new(Self {
            channel_id: channel_id.into(),
            session_db: session_db.into(),
            orchestrator,
            state: Arc::new(RwLock::new(RuntimeState {
                status: ChannelStatus::Disconnected,
                client: None,
                task: None,
            })),
            state_changed: Arc::new(Notify::new()),
            status_tx,
            discover_cache: RwLock::new(None),
        })
    }

    async fn connected_client(&self) -> Result<Arc<Client>, ChannelError> {
        let guard = self.state.read().await;
        if !matches!(guard.status, ChannelStatus::Connected { .. }) {
            return Err(ChannelError::NotConnected(self.channel_id.clone()));
        }
        guard
            .client
            .clone()
            .ok_or_else(|| ChannelError::NotConnected(self.channel_id.clone()))
    }

    async fn set_startup_error(&self, message: String) {
        set_startup_error_state(
            &self.state,
            &self.status_tx,
            &self.state_changed,
            message,
        )
        .await;
    }
}

#[async_trait]
impl ChannelController for WhatsAppManager {
    fn channel_id(&self) -> &str {
        &self.channel_id
    }

    async fn status(&self) -> ChannelStatus {
        self.state.read().await.status.clone()
    }

    async fn subscribe_status(&self) -> broadcast::Receiver<ChannelStatus> {
        self.status_tx.subscribe()
    }

    async fn link(&self) -> Result<ChannelStatus, ChannelError> {
        self.link_with_options(LinkOptions::default()).await
    }

    async fn link_with_options(&self, options: LinkOptions) -> Result<ChannelStatus, ChannelError> {
        let phone_number = options
            .phone_number
            .as_deref()
            .map(|s| s.chars().filter(|c| c.is_ascii_digit()).collect::<String>())
            .filter(|s| !s.is_empty());
        let use_pair_code = phone_number.is_some();

        {
            let guard = self.state.read().await;
            if matches!(
                guard.status,
                ChannelStatus::Connected { .. }
                    | ChannelStatus::Connecting
                    | ChannelStatus::PairingCode { .. }
            ) || (!use_pair_code && matches!(guard.status, ChannelStatus::PairingQr { .. }))
            {
                return Ok(guard.status.clone());
            }
        }

        {
            let mut guard = self.state.write().await;
            if let Some(old_task) = guard.task.take() {
                old_task.abort();
            }
            guard.status = ChannelStatus::Connecting;
            guard.client = None;
        }

        let backend = open_session_store(
            &self.session_db,
            &self.state,
            &self.status_tx,
            &self.state_changed,
        )
        .await?;

        let orch = self.orchestrator.clone();
        let state_ref = self.state.clone();
        let notify = self.state_changed.clone();
        let quoted_cache = Arc::new(RwLock::new(HashMap::new()));
        let cache_for_events = quoted_cache.clone();
        let admin_cache: GroupAdminCache = Arc::new(RwLock::new(HashMap::new()));
        let admin_cache_for_events = admin_cache.clone();
        let status_tx = self.status_tx.clone();
        let channel_id = self.channel_id.clone();
        let (server_acks, _) = broadcast::channel(256);
        let ack_tx_for_events = server_acks.clone();

        let device_os = std::env::var("WHATSAPP_DEVICE_NAME")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "JambMax Tutor".to_string());

        let mut builder = Bot::builder().with_backend(backend).with_device_props(
            DevicePropsOverride::new()
                .with_os(device_os)
                .with_platform_type(wa::device_props::PlatformType::CHROME),
        );
        if let Some(phone) = phone_number {
            let custom_code = options
                .custom_code
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty());
            builder = builder.with_pair_code(PairCodeOptions {
                phone_number: phone,
                custom_code,
                ..Default::default()
            });
        }

        let bot = match builder
            .on_event(move |event, client| {
                let orch = orch.clone();
                let state_ref = state_ref.clone();
                let notify = notify.clone();
                let status_tx = status_tx.clone();
                let cache_for_events = cache_for_events.clone();
                let admin_cache_for_events = admin_cache_for_events.clone();
                let channel_id = channel_id.clone();
                let ack_tx_for_events = ack_tx_for_events.clone();
                async move {
                    let next_status = match event.as_ref() {
                        Event::PairingQrCode(qr) => {
                            if use_pair_code {
                                tracing::debug!("QR rotated while phone-number pair code active");
                                None
                            } else {
                                tracing::debug!("WhatsApp QR code ready for scanning");
                                if std::env::var("PRINT_QR").as_deref() == Ok("1")
                                    && let Err(err) = qr2term::print_qr(&qr.code)
                                {
                                    tracing::warn!(%err, "failed to render terminal QR");
                                }
                                Some(ChannelStatus::PairingQr {
                                    qr_code: qr.code.clone(),
                                })
                            }
                        }
                        Event::PairingCode(pc) => {
                            tracing::info!(code = %pc.code, "WhatsApp phone pairing code ready");
                            Some(ChannelStatus::PairingCode {
                                code: pc.code.clone(),
                            })
                        }
                        Event::PairingCodeError(err) => {
                            let msg = format!("WhatsApp pairing code error: {err:?}");
                            tracing::error!("{msg}");
                            Some(ChannelStatus::Error { message: msg })
                        }
                        Event::PairSuccess(pair) => {
                            tracing::info!(id = %pair.id, "WhatsApp paired, finishing sync");
                            Some(ChannelStatus::Connecting)
                        }
                        Event::PairError(err) => {
                            let msg = format!("pairing failed: {err:?}");
                            tracing::error!(%msg);
                            Some(ChannelStatus::Error { message: msg })
                        }
                        Event::PairingQrCodesExhausted(_) => {
                            let msg =
                                "QR code expired before scanning; call /link again".to_string();
                            tracing::warn!("{msg}");
                            Some(ChannelStatus::Error { message: msg })
                        }
                        Event::QrScannedWithoutMultidevice(_) => {
                            let msg =
                                "multi-device is not enabled on this WhatsApp account".to_string();
                            tracing::error!("{msg}");
                            Some(ChannelStatus::Error { message: msg })
                        }
                        Event::ClientOutdated(_) => {
                            let msg = "WhatsApp Web client version is outdated".to_string();
                            tracing::error!("{msg}");
                            Some(ChannelStatus::Error { message: msg })
                        }
                        Event::Connected(_) => {
                            let snap = client.persistence_manager().get_device_snapshot();
                            let account = snap.pn.as_ref().map(|j| format!("+{}", j.user));
                            tracing::info!(?account, "WhatsApp client connected");
                            Some(ChannelStatus::Connected { account })
                        }
                        Event::LoggedOut(_) => {
                            let msg = "WhatsApp session logged out; call /link to re-pair".to_string();
                            tracing::warn!("{msg}");
                            Some(ChannelStatus::Error { message: msg })
                        }
                        Event::Disconnected(d) => {
                            tracing::warn!(?d, "WhatsApp client disconnected");
                            let guard = state_ref.read().await;
                            if matches!(guard.status, ChannelStatus::Error { .. }) {
                                None
                            } else {
                                Some(ChannelStatus::Disconnected)
                            }
                        }
                        Event::Messages(batch) => {
                            for item in batch.messages.iter() {
                                if item.info.source.is_from_me {
                                    continue;
                                }
                                let chat_jid = item.info.source.chat.to_string();
                                let sender_jid = item.info.source.sender.to_string();
                                let sender_is_admin = if chat_jid.ends_with("@g.us") {
                                    sender_is_group_admin(
                                        &client,
                                        &admin_cache_for_events,
                                        &chat_jid,
                                        &sender_jid,
                                    )
                                    .await
                                } else {
                                    // Channels/newsletters: fail-safe, do not auto-delete.
                                    true
                                };

                                if let Some(inbound) = map_wa_message(
                                    &channel_id,
                                    &item.message,
                                    &item.info,
                                    None,
                                    sender_is_admin,
                                ) {
                                    if !inbound.content.is_empty() {
                                        let mut cache = cache_for_events.write().await;
                                        if cache.len() >= 500
                                            && let Some(oldest_key) = cache.keys().next().cloned()
                                        {
                                            cache.remove(&oldest_key);
                                        }
                                        cache.insert(
                                            item.info.id.to_string(),
                                            QuotedContext {
                                                participant_jid: sender_jid.clone(),
                                                text: inbound.content.clone(),
                                            },
                                        );
                                    }
                                    let _ = orch.ingest(inbound).await;
                                }
                            }
                            None
                        }
                        Event::ServerAck(ack) => {
                            let _ = ack_tx_for_events.send(ack.clone());
                            if let Some(error) = ack.error.as_deref() {
                                tracing::warn!(
                                    channel = %channel_id,
                                    msg_id = %ack.id,
                                    from = ?ack.from.as_ref().map(|j| j.to_string()),
                                    class = ?ack.class,
                                    error = %error,
                                    "WhatsApp server rejected outbound stanza (nack); 420 usually means server-side rate-limit or group-send restriction on this account/group"
                                );
                            }
                            None
                        }
                        Event::HistorySync(lazy) => {
                            match lazy.get() {
                                Some(sync) => {
                                    let inbounds = history_sync_to_inbounds(&channel_id, sync);
                                    let mut persisted = 0usize;
                                    for inbound in inbounds {
                                        let outcome = orch.ingest_history(inbound).await;
                                        if matches!(
                                            outcome,
                                            whatsapp_agent_orchestrator::IngestOutcome::Buffered { .. }
                                        ) {
                                            persisted += 1;
                                        }
                                    }
                                    tracing::info!(
                                        channel = %channel_id,
                                        conversations = sync.conversations.len(),
                                        persisted,
                                        "processed history sync"
                                    );
                                }
                                None => {
                                    tracing::warn!(channel = %channel_id, "failed to decode history sync payload");
                                }
                            }
                            None
                        }
                        _ => None,
                    };

                    if let Some(status) = next_status {
                        state_ref.write().await.status = status.clone();
                        let _ = status_tx.send(status);
                        notify.notify_waiters();
                    }
                }
            })
            .build()
            .await
        {
            Ok(bot) => bot,
            Err(error) => {
                let message = format!("whatsapp client error: {error}");
                self.set_startup_error(message.clone()).await;
                return Err(ChannelError::SendFailed(message));
            }
        };

        let client = bot.client();
        self.orchestrator
            .register_channel(Arc::new(WhatsAppChannel::with_quoted_cache(
                self.channel_id.clone(),
                client.clone(),
                quoted_cache,
                server_acks,
                None,
            )))
            .await;

        let state_for_task = self.state.clone();
        let notify_for_task = self.state_changed.clone();
        let task = tokio::spawn(async move {
            bot.run().await;
            let mut guard = state_for_task.write().await;
            if !matches!(
                guard.status,
                ChannelStatus::Disconnected | ChannelStatus::Error { .. }
            ) {
                guard.status = ChannelStatus::Disconnected;
                notify_for_task.notify_waiters();
            }
        });

        {
            let mut guard = self.state.write().await;
            guard.client = Some(client);
            guard.task = Some(task);
        }

        // Wait briefly for initial QR/pair code, Connected, or Error state.
        let _ = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let current = self.state.read().await.status.clone();
                let ready = match current {
                    ChannelStatus::Connected { .. }
                    | ChannelStatus::PairingCode { .. }
                    | ChannelStatus::Error { .. } => true,
                    ChannelStatus::PairingQr { .. } => !use_pair_code,
                    _ => false,
                };
                if ready {
                    break;
                }
                self.state_changed.notified().await;
            }
        })
        .await;

        Ok(self.state.read().await.status.clone())
    }

    async fn unlink(&self) -> Result<(), ChannelError> {
        let (client, task) = {
            let mut guard = self.state.write().await;
            guard.status = ChannelStatus::Disconnected;
            (guard.client.take(), guard.task.take())
        };

        if let Some(c) = client {
            let _ = c.logout().await;
            let _ = c.shutdown().await;
        }
        if let Some(t) = task {
            t.abort();
        }
        *self.discover_cache.write().await = None;
        let _ = self.status_tx.send(ChannelStatus::Disconnected);
        self.state_changed.notify_waiters();
        Ok(())
    }

    async fn discover_rooms(&self) -> Result<Vec<DiscoveredRoom>, ChannelError> {
        {
            let guard = self.discover_cache.read().await;
            if let Some((cached_at, rooms)) = guard.as_ref()
                && cached_at.elapsed() < DISCOVER_CACHE_TTL
            {
                return Ok(rooms.clone());
            }
        }

        let client = self.connected_client().await?;

        let groups_api = client.groups();
        let newsletter_api = client.newsletter();
        let (groups_res, newsletters_res) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(20), groups_api.list_participating()),
            tokio::time::timeout(Duration::from_secs(5), newsletter_api.list_subscribed()),
        );

        let groups = match groups_res {
            Ok(Ok(g)) => g,
            Ok(Err(e)) => {
                if let Some((_, stale)) = self.discover_cache.read().await.as_ref() {
                    tracing::warn!(%e, "group discovery failed; returning cached rooms");
                    return Ok(stale.clone());
                }
                return Err(ChannelError::SendFailed(format!(
                    "failed to list groups: {e}"
                )));
            }
            Err(_) => {
                if let Some((_, stale)) = self.discover_cache.read().await.as_ref() {
                    tracing::warn!("group discovery timed out; returning cached rooms");
                    return Ok(stale.clone());
                }
                return Err(ChannelError::SendFailed(
                    "failed to list groups: timed out after 20s".into(),
                ));
            }
        };

        let mut discovered = Vec::with_capacity(groups.len());
        for group in groups {
            let external_id = group.id.to_string();
            discovered.push(DiscoveredRoom {
                channel: self.channel_id.clone(),
                name: group.subject.unwrap_or_else(|| external_id.clone()),
                external_id,
                kind: RoomKind::Group,
            });
        }

        match newsletters_res {
            Ok(Ok(newsletters)) => {
                for nl in newsletters {
                    discovered.push(DiscoveredRoom {
                        channel: self.channel_id.clone(),
                        external_id: nl.jid.to_string(),
                        kind: RoomKind::Channel,
                        name: nl.name,
                    });
                }
            }
            Ok(Err(err)) => {
                tracing::debug!(%err, "failed to list subscribed WhatsApp channels (continuing with groups)");
            }
            Err(_) => {
                tracing::debug!("newsletter discovery timed out after 5s (continuing with groups)");
            }
        }

        discovered.sort_by(|a, b| a.name.cmp(&b.name));
        *self.discover_cache.write().await = Some((Instant::now(), discovered.clone()));
        Ok(discovered)
    }

    async fn join_room(&self, req: JoinRoomRequest) -> Result<JoinedRoom, ChannelError> {
        let client = self.connected_client().await?;
        let target = req.target.trim();
        if target.is_empty() {
            return Err(ChannelError::InvalidRequest(
                "target cannot be empty".into(),
            ));
        }

        let res = match req.kind {
            RoomKind::Group => {
                let res = client
                    .groups()
                    .join_with_invite_code(target)
                    .await
                    .map_err(|e| ChannelError::SendFailed(format!("failed to join group: {e}")))?;
                Ok(JoinedRoom {
                    channel: self.channel_id.clone(),
                    external_id: res.group_jid().to_string(),
                    kind: RoomKind::Group,
                    name: None,
                })
            }
            RoomKind::Channel => {
                let meta = if target.ends_with("@newsletter") {
                    let jid = Jid::from_str(target).map_err(|e| {
                        ChannelError::InvalidRequest(format!("invalid channel jid: {e}"))
                    })?;
                    client.newsletter().join(&jid).await.map_err(|e| {
                        ChannelError::SendFailed(format!("failed to join channel: {e}"))
                    })?
                } else {
                    let info = client
                        .newsletter()
                        .get_metadata_by_invite(target)
                        .await
                        .map_err(|e| {
                            ChannelError::SendFailed(format!("invalid channel invite: {e}"))
                        })?;
                    client.newsletter().join(&info.jid).await.map_err(|e| {
                        ChannelError::SendFailed(format!("failed to join channel: {e}"))
                    })?
                };
                Ok(JoinedRoom {
                    channel: self.channel_id.clone(),
                    external_id: meta.jid.to_string(),
                    kind: RoomKind::Channel,
                    name: Some(meta.name),
                })
            }
        };
        if res.is_ok() {
            *self.discover_cache.write().await = None;
        }
        res
    }

    async fn request_room_history(
        &self,
        external_room_id: &str,
        oldest_msg_id: &str,
        oldest_msg_from_me: bool,
        oldest_msg_timestamp_ms: i64,
        count: u32,
    ) -> Result<String, ChannelError> {
        let client = self.connected_client().await?;
        let chat_jid = Jid::from_str(external_room_id)
            .map_err(|e| ChannelError::InvalidRequest(format!("invalid room jid: {e}")))?;
        let count = i32::try_from(count.clamp(1, 50))
            .map_err(|_| ChannelError::InvalidRequest("invalid history count".to_string()))?;
        let request_id = client
            .fetch_message_history(
                &chat_jid,
                oldest_msg_id,
                oldest_msg_from_me,
                oldest_msg_timestamp_ms,
                count,
            )
            .await
            .map_err(|e| ChannelError::SendFailed(format!("failed to request history: {e}")))?;
        Ok(request_id)
    }
}

type GroupAdminCache = Arc<RwLock<HashMap<String, (Instant, HashSet<String>)>>>;

async fn sender_is_group_admin(
    client: &Arc<Client>,
    cache: &GroupAdminCache,
    group_jid: &str,
    sender_jid: &str,
) -> bool {
    const TTL: Duration = Duration::from_secs(300);

    if let Some((fetched_at, admins)) = cache.read().await.get(group_jid)
        && fetched_at.elapsed() < TTL
    {
        return is_jid_in_admin_set(admins, sender_jid);
    }

    let parsed_group = match Jid::from_str(group_jid) {
        Ok(j) => j,
        Err(_) => return true, // fail-safe: unknown -> don't auto-delete
    };

    let metadata = match client.groups().fetch_metadata(&parsed_group).await {
        Ok(m) => m,
        Err(err) => {
            tracing::warn!(group = %group_jid, %err, "failed to fetch group metadata for admin check");
            return true; // fail-safe
        }
    };

    let mut admins = HashSet::new();
    for participant in &metadata.participants {
        if !participant.is_admin() {
            continue;
        }
        insert_jid_variants(&mut admins, &participant.jid);
        if let Some(phone) = &participant.phone_number {
            insert_jid_variants(&mut admins, phone);
        }
        if let Some(lid) = &participant.lid {
            insert_jid_variants(&mut admins, lid);
        }
    }

    let is_admin = is_jid_in_admin_set(&admins, sender_jid);
    cache
        .write()
        .await
        .insert(group_jid.to_string(), (Instant::now(), admins));
    is_admin
}

fn insert_jid_variants(set: &mut HashSet<String>, jid: &Jid) {
    set.insert(jid.to_string());
    set.insert(format!("{}@{}", jid.user, jid.server));
    set.insert(jid.user.to_string());
}

fn is_jid_in_admin_set(admins: &HashSet<String>, sender_jid: &str) -> bool {
    if admins.contains(sender_jid) {
        return true;
    }
    if let Ok(parsed) = Jid::from_str(sender_jid) {
        let bare = format!("{}@{}", parsed.user, parsed.server);
        if admins.contains(&bare) || admins.contains(parsed.user.as_str()) {
            return true;
        }
    }
    false
}

fn history_sync_to_inbounds(channel_id: &str, sync: &wa::HistorySync) -> Vec<ChannelInbound> {
    let mut out = Vec::new();
    for conv in &sync.conversations {
        if conv.id.is_empty() {
            continue;
        }
        let chat_jid = conv.id.clone();
        let Some(room_kind) = classify_whatsapp_jid(&chat_jid) else {
            continue;
        };

        for hist_msg in &conv.messages {
            let Some(web_msg) = hist_msg.message.as_option() else { continue };
            let Some(msg) = web_msg.message.as_option() else { continue };
            let key = web_msg.key.as_option();
            let external_message_id = key.and_then(|k| k.id.clone());
            let from_me = key.and_then(|k| k.from_me).unwrap_or(false);
            if from_me {
                continue;
            }
            let sender_jid = key
                .and_then(|k| k.participant.clone())
                .or_else(|| web_msg.participant.clone())
                .unwrap_or_else(|| chat_jid.clone());
            let sender_name = web_msg
                .push_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| sender_jid.clone());

            let timestamp_epoch_ms = web_msg
                .message_timestamp
                .map(|ts| (ts as i64).saturating_mul(1000));
            let Some(mut inbound) = wa_message_to_history_inbound(
                HistoryMessageContext {
                    channel_id,
                    chat_jid: &chat_jid,
                    room_kind,
                    sender_jid: &sender_jid,
                    sender_name: &sender_name,
                    external_message_id: external_message_id.clone(),
                    timestamp_epoch_ms,
                },
                msg,
            ) else { continue };
            inbound.sender_is_admin = false;
            out.push(inbound);
        }
    }
    out
}

struct HistoryMessageContext<'a> {
    channel_id: &'a str,
    chat_jid: &'a str,
    room_kind: RoomKind,
    sender_jid: &'a str,
    sender_name: &'a str,
    external_message_id: Option<String>,
    timestamp_epoch_ms: Option<i64>,
}

fn wa_message_to_history_inbound(
    context: HistoryMessageContext<'_>,
    msg: &wa::Message,
) -> Option<ChannelInbound> {
    let mut content = String::new();
    let mut attachments = Vec::new();
    let mut has_link = false;

    if let Some(text) = msg.conversation.as_ref() {
        content = text.clone();
        has_link = text_contains_link(&content);
    } else if let Some(ext) = msg.extended_text_message.as_option() {
        content = ext.text.clone().unwrap_or_default();
        has_link = text_contains_link(&content)
            || ext.matched_text.as_deref().is_some_and(text_contains_link);
    } else if let Some(img) = msg.image_message.as_option() {
        let caption = img.caption.clone().filter(|c| !c.trim().is_empty());
        if let Some(ref cap) = caption { content = cap.clone(); has_link = text_contains_link(cap); }
        attachments.push(Attachment { kind: AttachmentKind::Image, caption, summary: None });
    } else if let Some(vid) = msg.video_message.as_option() {
        let caption = vid.caption.clone().filter(|c| !c.trim().is_empty());
        if let Some(ref cap) = caption { content = cap.clone(); has_link = text_contains_link(cap); }
        attachments.push(Attachment { kind: AttachmentKind::Video, caption, summary: None });
    } else if let Some(sticker) = msg.sticker_message.as_option() {
        let _ = sticker;
        attachments.push(Attachment { kind: AttachmentKind::Sticker, caption: None, summary: None });
    } else if let Some(doc) = msg.document_message.as_option() {
        let caption = doc.caption.clone().or_else(|| doc.file_name.clone()).filter(|c| !c.trim().is_empty());
        if let Some(ref cap) = caption { has_link = text_contains_link(cap); }
        attachments.push(Attachment { kind: AttachmentKind::Document, caption, summary: None });
    } else {
        msg.audio_message.as_option()?;
        attachments.push(Attachment { kind: AttachmentKind::Audio, caption: None, summary: None });
    }

    if content.trim().is_empty() && attachments.is_empty() {
        return None;
    }

    Some(ChannelInbound {
        channel: context.channel_id.to_string(),
        external_room_id: context.chat_jid.to_string(),
        room_kind: context.room_kind,
        external_message_id: context.external_message_id,
        sender_name: context.sender_name.to_string(),
        sender_id: Some(context.sender_jid.to_string()),
        sender_is_admin: false,
        content,
        reply_to: None,
        reaction: None,
        is_bot_mentioned: false,
        attachments,
        has_link,
        timestamp_epoch_ms: context.timestamp_epoch_ms,
    })
}

fn map_wa_message(
    channel_id: &str,
    msg: &wa::Message,
    info: &MessageInfo,
    own_user: Option<&str>,
    sender_is_admin: bool,
) -> Option<ChannelInbound> {
    let chat_jid = info.source.chat.to_string();
    let room_kind = classify_whatsapp_jid(&chat_jid)?;
    let sender_id = Some(info.source.sender.to_string());

    let sender_name = if info.push_name.trim().is_empty() {
        info.source.sender.user.to_string()
    } else {
        info.push_name.to_string()
    };

    if let Some(reaction) = msg.reaction_message.as_option() {
        let target_id = reaction
            .key
            .as_option()
            .and_then(|k| k.id.clone())
            .unwrap_or_default();
        let emoji = reaction.text.clone().unwrap_or_default();
        if target_id.is_empty() || emoji.is_empty() {
            return None;
        }
        return Some(ChannelInbound {
            channel: channel_id.to_string(),
            external_room_id: chat_jid,
            room_kind,
            external_message_id: Some(info.id.to_string()),
            sender_name,
            sender_id,
            sender_is_admin,
            content: String::new(),
            reply_to: None,
            reaction: Some(ReactionEvent {
                target_message_id: target_id,
                emoji,
            }),
            is_bot_mentioned: false,
            attachments: vec![],
            has_link: false,
            timestamp_epoch_ms: Some(info.timestamp.as_millis()),
        });
    }

    let mut content = String::new();
    let mut attachments = Vec::new();
    let mut ctx_info: Option<&wa::ContextInfo> = None;
    let mut has_link = false;

    if let Some(ref text) = msg.conversation {
        content = text.clone();
        has_link = text_contains_link(&content);
    } else if let Some(ext) = msg.extended_text_message.as_option() {
        content = ext.text.clone().unwrap_or_default();
        ctx_info = ext.context_info.as_option();
        has_link = text_contains_link(&content)
            || ext
                .matched_text
                .as_deref()
                .is_some_and(text_contains_link);
    } else if let Some(img) = msg.image_message.as_option() {
        let caption = img.caption.clone().filter(|c| !c.trim().is_empty());
        if let Some(ref cap) = caption {
            content = cap.clone();
            has_link = text_contains_link(cap);
        }
        attachments.push(Attachment {
            kind: AttachmentKind::Image,
            caption,
            summary: None,
        });
        ctx_info = img.context_info.as_option();
    } else if let Some(vid) = msg.video_message.as_option() {
        let caption = vid.caption.clone().filter(|c| !c.trim().is_empty());
        if let Some(ref cap) = caption {
            content = cap.clone();
            has_link = text_contains_link(cap);
        }
        attachments.push(Attachment {
            kind: AttachmentKind::Video,
            caption,
            summary: None,
        });
        ctx_info = vid.context_info.as_option();
    } else if let Some(sticker) = msg.sticker_message.as_option() {
        attachments.push(Attachment {
            kind: AttachmentKind::Sticker,
            caption: None,
            summary: None,
        });
        ctx_info = sticker.context_info.as_option();
    } else if let Some(aud) = msg.audio_message.as_option() {
        attachments.push(Attachment {
            kind: AttachmentKind::Audio,
            caption: None,
            summary: None,
        });
        ctx_info = aud.context_info.as_option();
    } else {
        let doc = msg.document_message.as_option()?;
        let caption = doc
            .caption
            .clone()
            .or_else(|| doc.file_name.clone())
            .filter(|c| !c.trim().is_empty());
        if let Some(ref cap) = caption {
            has_link = text_contains_link(cap);
        }
        attachments.push(Attachment {
            kind: AttachmentKind::Document,
            caption,
            summary: None,
        });
        ctx_info = doc.context_info.as_option();
    }

    if content.trim().is_empty() && attachments.is_empty() {
        return None;
    }

    let reply_to = ctx_info.and_then(|ctx| {
        let quoted_id = ctx.stanza_id.clone()?;
        let quoted_sender = ctx.participant.clone().unwrap_or_else(|| "Someone".into());
        let excerpt = ctx
            .quoted_message
            .as_option()
            .and_then(|qm| {
                qm.conversation.clone().or_else(|| {
                    qm.extended_text_message
                        .as_option()
                        .and_then(|e| e.text.clone())
                })
            })
            .unwrap_or_default();
        Some(QuotedMessage {
            message_id: quoted_id,
            sender_name: quoted_sender,
            excerpt,
        })
    });

    let is_bot_mentioned = match (ctx_info, own_user) {
        (Some(ctx), Some(me)) => ctx.mentioned_jid.iter().any(|j| j.starts_with(me)),
        _ => false,
    };

    Some(ChannelInbound {
        channel: channel_id.to_string(),
        external_room_id: chat_jid,
        room_kind,
        external_message_id: Some(info.id.to_string()),
        sender_name,
        sender_id,
        sender_is_admin,
        content,
        reply_to,
        reaction: None,
        is_bot_mentioned,
        attachments,
        has_link,
        timestamp_epoch_ms: Some(info.timestamp.as_millis()),
    })
}

fn text_contains_link(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("www.")
        || lower.contains("wa.me/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_store_open_failure_publishes_error_instead_of_staying_connecting() {
        let state = RwLock::new(RuntimeState {
            status: ChannelStatus::Connecting,
            client: None,
            task: None,
        });
        let (status_tx, mut status_rx) = broadcast::channel(1);
        let state_changed = Notify::new();
        let error = session_store_open_error(
            "simulated SQLite open failure",
            &state,
            &status_tx,
            &state_changed,
        )
        .await;

        assert!(matches!(error, ChannelError::SendFailed(_)));
        let ChannelStatus::Error { message } = &state.read().await.status else {
            panic!("channel must leave Connecting after the store fails");
        };
        assert!(message.contains("whatsapp store error"));
        assert!(matches!(
            status_rx.try_recv(),
            Ok(ChannelStatus::Error { .. })
        ));
    }

    #[test]
    fn allows_only_groups_and_channels_and_blocks_dms() {
        assert_eq!(
            classify_whatsapp_jid("120363000000@g.us"),
            Some(RoomKind::Group)
        );
        assert_eq!(
            classify_whatsapp_jid("120363000000@newsletter"),
            Some(RoomKind::Channel)
        );
        assert_eq!(classify_whatsapp_jid("2348012345678@s.whatsapp.net"), None);
        assert_eq!(classify_whatsapp_jid("1234567890@lid"), None);
    }
}
