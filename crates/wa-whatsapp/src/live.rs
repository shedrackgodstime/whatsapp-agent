//! Live transport adapter around `whatsrust::bridge::WhatsAppBridge`.
//!
//! This is the only module in the workspace that is allowed to name `whatsrust`
//! types. Every whatsrust surface is projected into a typed `TutorObservation`
//! here, and every outbound effect is executed from a `BoundAction` whose
//! opaque refs are resolved only through the binder. No raw chat, message,
//! actor or vcard value enters a model-visible surface. Trusted inbound events
//! carry their verified raw keys in `RawContext` for use-case state and policy
//! checks only (ADR-0044); synthetic surfaces use local ids.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::error::PortError;
use wa_domain::model::{ChatId, GroupInfo, MessageId, Participant, Role, SenderId};
use wa_domain::observation::{
    BoundAction, ModerationAction, OpaqueActorRef, OpaqueChatRef, OpaqueMessageRef, OpaqueRef,
    QueueStatus, StateMutation,
};
use wa_domain::ports::{
    ActionSink, Delivery, GroupMutator, GroupReader, ObservationStream, ObservedEvent, RawContext,
};
use whatsrust::bridge::{
    BridgeConfig, BridgeState, PresenceEvent, WhatsAppBridge, WhatsAppInbound,
};
use whatsrust::bridge_events::BridgeEvent;

use crate::observation::{MessageBinding, ObservationMapper};

/// A live bridge and the typed surfaces it feeds.
pub struct WhatsAppTransport {
    bridge: Arc<WhatsAppBridge>,
    inbound: Mutex<mpsc::Receiver<WhatsAppInbound>>,
    presence: Mutex<mpsc::Receiver<PresenceEvent>>,
    events: Mutex<broadcast::Receiver<Arc<BridgeEvent>>>,
    observation: ObservationMapper,
    settings: Settings,
    cancel: CancellationToken,
    generation: u64,
}

/// The three real event sources multiplexed by `ObservationStream::next`.
enum NextSource {
    // The raw inbound payload is much larger than the other sources; boxing it
    // keeps the select enum small.
    Inbound(Option<Box<WhatsAppInbound>>),
    Presence(Option<PresenceEvent>),
    Bridge(Result<Arc<BridgeEvent>, broadcast::error::RecvError>),
}

/// Fallback for callers that do not coordinate scheduled sends with the binder.
fn default_generation() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(1)
}

/// Bind only the exact configured chats so scheduled sends can resolve their
/// digest-based refs before the first inbound observation (ADR-0042).
fn bind_scheduled_chats(observation: &ObservationMapper, settings: &Settings) {
    for raw in &settings.allowed_chats {
        observation.binder().chat_ref(raw);
    }
}

impl WhatsAppTransport {
    /// Start the bridge in the background with a locally generated binder
    /// generation. Callers that also schedule sends should prefer
    /// `start_with_generation` so both sides share one chat-ref namespace.
    pub fn start(settings: &Settings) -> PortResult<Self> {
        Self::start_with_generation(settings, default_generation())
    }

    /// Start the bridge with the process-scoped generation used by the agent's
    /// own `chat_ref_for` calls. Trusted configured chats are pre-bound so
    /// scheduled lessons resolve before the first observed chat.
    pub fn start_with_generation(settings: &Settings, generation: u64) -> PortResult<Self> {
        // Presence is a real in-process bridge surface. Wiring it here keeps it
        // available as a typed observation source without a second session.
        let (presence_tx, presence_rx) = mpsc::channel(256);
        let config = bridge_config(settings, presence_tx);
        prepare_db_path(&config.db_path)?;

        let (tx, rx) = mpsc::channel(256);
        let cancel = CancellationToken::new();
        let bridge = WhatsAppBridge::start(config, tx, cancel.clone());
        let events = bridge.subscribe_events();
        let observation = ObservationMapper::with_generation(settings, generation);
        bind_scheduled_chats(&observation, settings);

        Ok(Self {
            bridge: Arc::new(bridge),
            inbound: Mutex::new(rx),
            presence: Mutex::new(presence_rx),
            events: Mutex::new(events),
            observation,
            settings: settings.clone(),
            cancel,
            generation,
        })
    }

    /// The process-scoped generation used for every opaque ref in this binder.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Bind a trusted raw chat to the same opaque ref the use case derives
    /// with `wa_domain::observation::chat_ref_for`.
    pub fn chat_ref(&self, raw_chat: &str) -> OpaqueChatRef {
        self.observation.binder().chat_ref(raw_chat)
    }

    pub fn state(&self) -> BridgeState {
        self.bridge.state()
    }

    pub fn is_connected(&self) -> bool {
        self.bridge.is_connected()
    }

    /// Stop accepting work. The agent's observation loop wakes via `next()`.
    pub fn stop(&self) {
        self.cancel.cancel();
        self.bridge.stop();
    }

    pub async fn wait_stopped(&self, timeout: Duration) -> bool {
        self.bridge.wait_stopped(timeout).await
    }

    /// Next presence fact from the embedded bridge. No polling, no second
    /// session, and no WhatsApp message is sent to obtain it.
    pub async fn next_presence(&self) -> Option<PresenceEvent> {
        self.presence.lock().await.recv().await
    }

    /// Next unified bridge event, including outbound status. This is a
    /// projection of the same in-process bus the inbound channel uses.
    pub async fn next_bridge_event(&self) -> Option<Arc<BridgeEvent>> {
        self.events.lock().await.recv().await.ok()
    }

    /// Typed perception surface: binder/capability helpers used by conformance
    /// fixtures and by the use case when it needs a fresh capability snapshot.
    pub fn observation(&self) -> &ObservationMapper {
        &self.observation
    }

    /// Enforce the configured chat allowlist on a binder-resolved raw chat.
    /// The model never supplies this raw value or chooses a destination.
    fn ensure_chat_allowed(&self, raw_chat: &str) -> PortResult<()> {
        let allowed = self.settings.allowed_chats.is_empty()
            || self
                .settings
                .allowed_chats
                .iter()
                .any(|entry| entry == raw_chat);
        if allowed {
            Ok(())
        } else {
            Err(PortError::Invalid(
                "bound chat is not in the configured allowlist".to_owned(),
            ))
        }
    }

    /// Resolve a bound chat through the binder and enforce the configured chat
    /// allowlist.
    fn resolve_chat(&self, reference: &OpaqueChatRef) -> PortResult<String> {
        let raw = self
            .observation
            .binder()
            .chat_raw(reference)
            .ok_or_else(|| {
                PortError::NotFound("chat ref is not bound by this transport".to_owned())
            })?;
        self.ensure_chat_allowed(&raw)?;
        Ok(raw)
    }

    /// Resolve a message without assuming a chat; moderation targets carry only
    /// an opaque message ref, so their verified chat comes from the binder.
    fn resolve_message_any(&self, reference: &OpaqueMessageRef) -> PortResult<MessageBinding> {
        self.observation
            .binder()
            .message_raw(reference)
            .ok_or_else(|| {
                PortError::NotFound("message ref is not bound by this transport".to_owned())
            })
    }

    /// Resolve a bound target and verify it belongs to the same verified chat.
    fn resolve_message(
        &self,
        reference: &OpaqueMessageRef,
        raw_chat: &str,
    ) -> PortResult<MessageBinding> {
        let binding = self.resolve_message_any(reference)?;
        if binding.chat != raw_chat {
            return Err(PortError::Invalid(
                "bound target is not in the bound chat".to_owned(),
            ));
        }
        Ok(binding)
    }

    /// Send a bound text or tracked question. Presentation is already applied
    /// by the agent, so `text.value` is sent verbatim.
    async fn deliver_text(
        &self,
        chat: &OpaqueChatRef,
        text: &str,
        reply_to: Option<&OpaqueMessageRef>,
    ) -> PortResult<Delivery> {
        let raw_chat = self.resolve_chat(chat)?;
        let wa_id = match reply_to {
            Some(target) => {
                let binding = self.resolve_message(target, &raw_chat)?;
                let reply_sender = group_participant_jid(&raw_chat, &binding.sender);
                self.bridge
                    .send_reply_mentioned(&raw_chat, &binding.id, &reply_sender, text, &[])
                    .await
                    .map_err(|_| bridge_error("send reply"))?
            }
            None => self
                .bridge
                .send_message_with_id(&raw_chat, text)
                .await
                .map_err(|_| bridge_error("send text"))?,
        };
        Ok(Delivery {
            job_ref: None,
            wa_message_id_ref: Some(self.observation.binder().wa_message_ref(&raw_chat, &wa_id)),
            status: QueueStatus::Sent,
        })
    }

    /// Approved message revocation. The target chat and id come only from the
    /// binder's record of the verified observation.
    async fn revoke_bound(&self, reference: &OpaqueMessageRef) -> PortResult<Delivery> {
        let binding = self.resolve_message_any(reference)?;
        self.ensure_chat_allowed(&binding.chat)?;
        self.bridge
            .revoke_message(&binding.chat, &binding.id)
            .await
            .map_err(|_| bridge_error("revoke"))?;
        Ok(recorded_delivery())
    }

    /// Approved participant removal. The chat and participant JID come only
    /// from the binder's record of the verified observation.
    async fn remove_bound(&self, reference: &OpaqueActorRef) -> PortResult<Delivery> {
        let binding = self
            .observation
            .binder()
            .actor_raw(reference)
            .ok_or_else(|| {
                PortError::NotFound("actor ref is not bound by this transport".to_owned())
            })?;
        self.ensure_chat_allowed(&binding.chat)?;
        let participant = group_participant_jid(&binding.chat, &binding.sender);
        self.bridge
            .remove_participants(&binding.chat, &[participant.as_str()])
            .await
            .map_err(|_| bridge_error("remove participant"))?;
        Ok(recorded_delivery())
    }
}

/// A moderation action that is recorded by state, not delivered by WhatsApp.
/// No job or WhatsApp message id exists for it.
fn recorded_delivery() -> Delivery {
    Delivery {
        job_ref: None,
        wa_message_id_ref: None,
        status: QueueStatus::Queued,
    }
}

fn prepare_db_path(path: &Path) -> PortResult<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|err| {
            PortError::Unavailable(format!(
                "cannot create WhatsApp DB directory {}: {err}",
                parent.display()
            ))
        })?;
    }
    Ok(())
}

fn bridge_config(settings: &Settings, presence_tx: mpsc::Sender<PresenceEvent>) -> BridgeConfig {
    let wa = &settings.whatsapp;
    BridgeConfig {
        bridge_id: wa.bridge_id.clone(),
        db_path: Path::new(&wa.db_path).to_path_buf(),
        pair_phone: wa.pair_phone.clone(),
        device_name: wa.device_name.clone(),
        allowed_numbers: wa.allowed_numbers.clone(),
        min_send_interval_ms: wa.min_send_interval_ms,
        send_burst: wa.send_burst,
        max_reconnect_delay: Duration::from_secs(wa.max_reconnect_delay_secs),
        drain_timeout_secs: wa.drain_timeout_secs,
        skip_history_sync: wa.skip_history_sync,
        auto_mark_read: wa.auto_mark_read,
        presence_tx: Some(presence_tx),
        ..BridgeConfig::default()
    }
}

/// Trusted state context for an inbound observation (ADR-0044).
///
/// The typed observation keeps raw WhatsApp identity in the binder and exposes
/// only opaque refs. The runner, however, needs the transport-verified chat,
/// stanza id and sender for exact allowlist checks, durable deduplication,
/// evidence/state keys and operator identity. This context is use-case only;
/// no value here reaches a prompt or outward message.
fn inbound_context(raw: &WhatsAppInbound) -> PortResult<RawContext> {
    if raw.jid.trim().is_empty() || raw.id.trim().is_empty() {
        return Err(PortError::Invalid(
            "inbound event is missing a bound chat or message identity".to_owned(),
        ));
    }
    let sender = if raw.sender.trim().is_empty() {
        raw.sender_raw.as_str()
    } else {
        raw.sender.as_str()
    };
    if sender.trim().is_empty() {
        return Err(PortError::Invalid(
            "inbound event is missing a bound sender identity".to_owned(),
        ));
    }

    let chat = ChatId::try_new(raw.jid.as_str()).map_err(|_| {
        PortError::Invalid("inbound event has an invalid bound chat identity".to_owned())
    })?;
    let message = MessageId::try_new(raw.id.as_str()).map_err(|_| {
        PortError::Invalid("inbound event has an invalid bound message identity".to_owned())
    })?;
    let sender = SenderId::try_new(sender).map_err(|_| {
        PortError::Invalid("inbound event has an invalid bound sender identity".to_owned())
    })?;
    Ok(RawContext {
        chat,
        message,
        sender,
    })
}

/// Local-only context for synthetic surfaces. It contains no WhatsApp identity
/// at all: those surfaces are correlated through their opaque observation refs.
/// Inbound events are never synthetic; they have a verified raw identity.
fn synthetic_context(surface: &str, sequence: u64) -> PortResult<RawContext> {
    let namespace = match surface {
        "presence" => "presence",
        "outbound" => "outbound",
        _ => "bridge",
    };
    let chat = ChatId::try_new(format!("local:{namespace}"))
        .map_err(|_| PortError::Invalid("synthetic context has an invalid chat id".to_owned()))?;
    let message = MessageId::try_new(format!("local:{namespace}:{sequence}")).map_err(|_| {
        PortError::Invalid("synthetic context has an invalid message id".to_owned())
    })?;
    let sender = SenderId::try_new(format!("local:{namespace}:system"))
        .map_err(|_| PortError::Invalid("synthetic context has an invalid sender id".to_owned()))?;
    Ok(RawContext {
        chat,
        message,
        sender,
    })
}

/// WhatsApp group quote/reaction metadata needs the full participant JID.
/// The domain keeps the verified sender compact; only this transport boundary
/// expands it, and the model never sees or chooses this value.
fn group_participant_jid(chat: &str, sender: &str) -> String {
    if chat.ends_with("@g.us") && !sender.contains('@') {
        format!("{sender}@s.whatsapp.net")
    } else {
        sender.to_owned()
    }
}

/// Bridge failures are reported without their display text: a backend error
/// may embed a raw JID or message id, which must never reach logs or traces.
fn bridge_error(context: &str) -> PortError {
    PortError::Backend(format!("{context}: WhatsApp bridge operation failed"))
}

/// Research, silence and non-moderation state actions are terminal inside the
/// use case; they are not WhatsApp side effects and must fail closed here.
/// `RecordModeration` is handled by `ActionSink::execute` separately.
fn non_transport_error(action: &BoundAction) -> PortError {
    let kind = match action {
        BoundAction::ResearchBound { .. } => "research",
        BoundAction::NoopBound { .. } => "noop",
        BoundAction::StateBound {
            mutation: StateMutation::CompleteTopic { .. },
        } => "complete_topic",
        BoundAction::StateBound { .. } => "state",
        _ => "bound",
    };
    PortError::Invalid(format!("{kind} action is not a WhatsApp transport send"))
}

#[async_trait]
impl ObservationStream for WhatsAppTransport {
    async fn next(&self) -> PortResult<ObservedEvent> {
        loop {
            let mut inbound = self.inbound.lock().await;
            let mut presence = self.presence.lock().await;
            let mut events = self.events.lock().await;
            let selected = tokio::select! {
                _ = self.cancel.cancelled() => return Err(PortError::Cancelled),
                message = inbound.recv() => NextSource::Inbound(message.map(Box::new)),
                event = presence.recv() => NextSource::Presence(event),
                event = events.recv() => NextSource::Bridge(event),
            };
            drop(inbound);
            drop(presence);
            drop(events);

            match selected {
                NextSource::Inbound(Some(raw)) => {
                    let (observation, evidence) = self.observation.map_inbound_event(&raw);
                    let context = inbound_context(&raw)?;
                    return Ok(ObservedEvent {
                        observation,
                        evidence,
                        raw: context,
                    });
                }
                NextSource::Inbound(None) => {
                    return Err(PortError::Unavailable(
                        "WhatsApp inbound channel closed".to_owned(),
                    ));
                }
                NextSource::Presence(Some(raw)) => {
                    let (observation, evidence) = self.observation.map_presence_event(&raw);
                    let context = synthetic_context("presence", observation.sequence)?;
                    return Ok(ObservedEvent {
                        observation,
                        evidence,
                        raw: context,
                    });
                }
                NextSource::Presence(None) => {
                    return Err(PortError::Unavailable(
                        "WhatsApp presence channel closed".to_owned(),
                    ));
                }
                NextSource::Bridge(Ok(event)) => match &*event {
                    BridgeEvent::OutboundStatus(status) => {
                        let (observation, evidence) =
                            self.observation.map_outbound_status_event(status);
                        let context = synthetic_context("outbound", observation.sequence)?;
                        return Ok(ObservedEvent {
                            observation,
                            evidence,
                            raw: context,
                        });
                    }
                    // Inbound events are already delivered on the dedicated
                    // channel; consuming them here would duplicate observations.
                    BridgeEvent::Inbound(_) | BridgeEvent::Heartbeat => continue,
                },
                NextSource::Bridge(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                NextSource::Bridge(Err(broadcast::error::RecvError::Closed)) => {
                    return Err(PortError::Unavailable(
                        "WhatsApp bridge event channel closed".to_owned(),
                    ));
                }
            }
        }
    }
}

#[async_trait]
impl ActionSink for WhatsAppTransport {
    async fn execute(&self, action: &BoundAction) -> PortResult<Delivery> {
        match action {
            BoundAction::SendBound {
                chat,
                reply_to_current,
                text,
                ..
            } => {
                self.deliver_text(chat, &text.value, reply_to_current.as_ref())
                    .await
            }
            BoundAction::QuestionBound { chat, text, .. } => {
                self.deliver_text(chat, &text.value, None).await
            }
            BoundAction::ReactBound {
                chat,
                target,
                emoji,
            } => {
                let raw_chat = self.resolve_chat(chat)?;
                let binding = self.resolve_message(target, &raw_chat)?;
                let sender_jid = group_participant_jid(&raw_chat, &binding.sender);
                let sender = if binding.sender.trim().is_empty() {
                    None
                } else {
                    Some(sender_jid.as_str())
                };
                self.bridge
                    .send_reaction(
                        &raw_chat,
                        &binding.id,
                        sender,
                        emoji.as_str(),
                        binding.is_from_me,
                    )
                    .await
                    .map_err(|_| bridge_error("enqueue reaction"))?;
                Ok(Delivery {
                    job_ref: None,
                    wa_message_id_ref: None,
                    status: QueueStatus::Queued,
                })
            }
            BoundAction::StateBound {
                mutation:
                    StateMutation::RecordModeration {
                        action, target_ref, ..
                    },
            } => match (action, target_ref) {
                (ModerationAction::Revoke, OpaqueRef::Message(reference)) => {
                    self.revoke_bound(reference).await
                }
                (ModerationAction::Remove, OpaqueRef::Actor(reference)) => {
                    self.remove_bound(reference).await
                }
                // A warning is recorded in typed state only; no destructive
                // bridge operation is ever enqueued for it.
                (ModerationAction::Warn, _) => Ok(recorded_delivery()),
                _ => Err(PortError::Invalid(
                    "moderation target does not match the action".to_owned(),
                )),
            },
            other => Err(non_transport_error(other)),
        }
    }
}

#[async_trait]
impl GroupReader for WhatsAppTransport {
    async fn info(&self, chat: &ChatId) -> PortResult<GroupInfo> {
        let info = self
            .bridge
            .get_group_info(chat.as_str())
            .await
            .map_err(|_| bridge_error("group metadata"))?;
        let mut participants = Vec::with_capacity(info.participants.len());
        for participant in info.participants {
            if let Ok(id) = SenderId::try_new(participant.jid) {
                participants.push(Participant {
                    id,
                    role: if participant.is_admin {
                        Role::Admin
                    } else {
                        Role::Member
                    },
                });
            }
        }
        Ok(GroupInfo {
            chat: chat.clone(),
            subject: info.subject,
            participants,
        })
    }
}

#[async_trait]
impl GroupMutator for WhatsAppTransport {
    async fn revoke(&self, chat: &ChatId, message: &MessageId) -> PortResult<()> {
        // The bridge resolves the original sender from its store, so group
        // revokes of other people's messages use the correct admin revoke type.
        self.bridge
            .revoke_message(chat.as_str(), message.as_str())
            .await
            .map_err(|_| bridge_error("revoke"))
    }

    async fn remove(&self, chat: &ChatId, sender: &Participant) -> PortResult<()> {
        self.bridge
            .remove_participants(chat.as_str(), &[sender.id.as_str()])
            .await
            .map_err(|_| bridge_error("remove participant"))?;
        Ok(())
    }

    async fn set_role(&self, chat: &ChatId, sender: &Participant, role: Role) -> PortResult<()> {
        let participants = [sender.id.as_str()];
        let result = match role {
            Role::Admin => {
                self.bridge
                    .promote_participants(chat.as_str(), &participants)
                    .await
            }
            Role::Member => {
                self.bridge
                    .demote_participants(chat.as_str(), &participants)
                    .await
            }
            _ => {
                return Err(PortError::Invalid(format!("unsupported role: {role:?}")));
            }
        };
        result.map_err(|_| bridge_error("set role"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wa_domain::observation::{
        ModelText, SilenceReason, SourceKind, StateMutation, TopicRef, chat_ref_for,
    };
    use whatsrust::bridge::{
        InboundContent, MessageFlags as BridgeMessageFlags, ReplyContext as BridgeReplyContext,
    };

    fn raw_text(text: &str, group: bool) -> WhatsAppInbound {
        WhatsAppInbound {
            sequence: 1,
            bridge_id: "whatsapp-agent".to_owned(),
            jid: "120363414161396572@g.us".to_owned(),
            id: "A5E3B99AD3DF0FBAE8D474873C820EC6".to_owned(),
            content: InboundContent::Text {
                body: text.to_owned(),
                link_preview: None,
            },
            sender: "2349122627494@s.whatsapp.net".to_owned(),
            sender_raw: "112331027706043@lid".to_owned(),
            push_name: "KING JAY".to_owned(),
            timestamp: 1_700_000_000,
            reply_to: None,
            is_from_me: false,
            is_group: group,
            mentions: Vec::new(),
            ephemeral_expiration: None,
            flags: BridgeMessageFlags {
                is_forwarded: true,
                forwarding_score: 2,
                is_view_once: false,
            },
        }
    }

    #[test]
    fn group_participant_jid_expands_only_bare_group_senders() {
        let group = "120363414161396572@g.us";
        assert_eq!(
            group_participant_jid(group, "2348106356842"),
            "2348106356842@s.whatsapp.net"
        );
        assert_eq!(
            group_participant_jid(group, "2348106356842@s.whatsapp.net"),
            "2348106356842@s.whatsapp.net"
        );
        assert_eq!(
            group_participant_jid("2349127019076@s.whatsapp.net", "2348106356842"),
            "2348106356842"
        );
    }

    #[test]
    fn inbound_context_binds_verified_identity_outside_the_observation() {
        let raw = raw_text("Good morning class", true);
        let mapper = ObservationMapper::with_generation(&Settings::default(), 7);
        let observation = mapper.map_inbound(&raw);
        let context = inbound_context(&raw).expect("typed context");

        let encoded = serde_json::to_string(&observation).expect("observation serializes");
        for forbidden in [&raw.jid, &raw.id, &raw.sender, &raw.sender_raw] {
            assert!(
                !encoded.contains(forbidden),
                "observation leaked raw identity"
            );
        }
        assert_eq!(context.chat.as_str(), raw.jid);
        assert_eq!(context.message.as_str(), raw.id);
        assert_eq!(context.sender.as_str(), raw.sender);

        let settings = Settings {
            allowed_chats: vec![raw.jid.clone()],
            ..Settings::default()
        };
        assert!(wa_domain::policy::is_chat_allowed(&context.chat, &settings));
    }

    #[test]
    fn inbound_dedup_identity_follows_the_stanza_id_not_the_sequence() {
        let raw = raw_text("Good morning class", true);
        let mut redelivered = raw.clone();
        redelivered.sequence = raw.sequence + 99;

        let first = inbound_context(&raw).expect("first context");
        let second = inbound_context(&redelivered).expect("redelivered context");
        assert_eq!(
            first, second,
            "a redelivery must share the trusted state key"
        );
    }

    #[test]
    fn quoted_reply_context_keeps_the_real_message_identity() {
        let mut raw = raw_text("Yes, that one", true);
        raw.reply_to = Some(BridgeReplyContext {
            stanza_id: "RAW_QUOTED_ID".to_owned(),
            participant: Some("2349127019076@s.whatsapp.net".to_owned()),
            quoted_text: Some("Here is the lesson".to_owned()),
        });
        let context = inbound_context(&raw).expect("typed context");
        assert_eq!(context.chat.as_str(), raw.jid);
        assert_eq!(context.message.as_str(), raw.id);
        assert_eq!(context.sender.as_str(), raw.sender);
    }

    #[test]
    fn quoted_raw_identity_is_binder_only() {
        let mut raw = raw_text("Yes, that one", true);
        raw.reply_to = Some(BridgeReplyContext {
            stanza_id: "RAW_MESSAGE_ID".to_owned(),
            participant: Some("2349127019076@s.whatsapp.net".to_owned()),
            quoted_text: Some("Here is the lesson".to_owned()),
        });
        let mapper = ObservationMapper::with_generation(&Settings::default(), 7);
        let observation = mapper.map_inbound(&raw);
        let encoded = serde_json::to_string(&observation).expect("observation serializes");
        assert!(!encoded.contains("RAW_MESSAGE_ID"));
        assert!(!encoded.contains("2349127019076"));
    }

    #[test]
    fn synthetic_context_contains_no_transport_identity() {
        let context = synthetic_context("outbound", 42).expect("synthetic context");
        assert!(context.chat.as_str().starts_with("local:outbound"));
        assert!(!context.chat.as_str().contains("whatsapp.net"));
        assert!(!context.chat.as_str().contains("@g.us"));
        assert!(!context.message.as_str().contains("wa_id"));
    }

    #[test]
    fn invalid_raw_identity_errors_never_echo_the_raw_value() {
        let mut raw = raw_text("hello", true);
        raw.sender.clear();
        raw.sender_raw.clear();
        let error = inbound_context(&raw).expect_err("blank sender is invalid");
        assert!(!format!("{error}").contains(&raw.jid));
        assert!(!format!("{error}").contains(&raw.id));
    }

    #[test]
    fn non_transport_actions_fail_closed_without_a_live_bridge() {
        let topic = TopicRef::new(7, 1);
        let actions = [
            BoundAction::ResearchBound {
                query: ModelText::new("find sources"),
                allowed_sources: vec![SourceKind::WebSearch],
                topic_ref: topic.clone(),
            },
            BoundAction::StateBound {
                mutation: StateMutation::CompleteTopic { topic_ref: topic },
            },
            BoundAction::NoopBound {
                reason: SilenceReason::NothingToAdd,
            },
        ];
        for action in &actions {
            let error = non_transport_error(action);
            assert_eq!(
                error,
                PortError::Invalid(match action {
                    BoundAction::ResearchBound { .. } => {
                        "research action is not a WhatsApp transport send".to_owned()
                    }
                    BoundAction::StateBound { .. } => {
                        "complete_topic action is not a WhatsApp transport send".to_owned()
                    }
                    _ => "noop action is not a WhatsApp transport send".to_owned(),
                })
            );
        }
    }

    #[test]
    fn recorded_moderation_delivery_has_no_transport_identity() {
        let delivery = recorded_delivery();
        assert!(delivery.job_ref.is_none());
        assert!(delivery.wa_message_id_ref.is_none());
        assert_eq!(delivery.status, QueueStatus::Queued);
    }

    #[test]
    fn bridge_settings_are_copied_without_leaking_config_types() {
        let mut settings = Settings::default();
        settings.whatsapp.db_path = "var/live.db".to_owned();
        settings.whatsapp.send_burst = 9;
        settings.whatsapp.allowed_numbers = vec!["2349122627494".to_owned()];
        let (presence_tx, _presence_rx) = mpsc::channel(4);
        let config = bridge_config(&settings, presence_tx);
        assert!(config.presence_tx.is_some());
        assert_eq!(config.db_path, Path::new("var/live.db"));
        assert_eq!(config.send_burst, 9);
        assert_eq!(config.allowed_numbers, settings.whatsapp.allowed_numbers);
        assert!(config.skip_history_sync);
    }

    #[test]
    fn allowed_chats_are_prebound_for_scheduled_sends() {
        let group = "120363414161396572@g.us";
        let other = "120363999999999999@g.us";
        let settings = Settings {
            allowed_chats: vec![group.to_owned()],
            ..Settings::default()
        };

        let observation = ObservationMapper::with_generation(&settings, 77);
        bind_scheduled_chats(&observation, &settings);

        let scheduled = chat_ref_for(77, group);
        assert_eq!(
            observation.binder().chat_raw(&scheduled).as_deref(),
            Some(group)
        );
        assert!(
            observation
                .binder()
                .chat_raw(&chat_ref_for(77, other))
                .is_none()
        );
    }
}
