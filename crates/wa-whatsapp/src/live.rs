//! Live transport adapter around `whatsrust::bridge::WhatsAppBridge`.
//!
//! This is the only module in the workspace that is allowed to name `whatsrust`
//! types. Everything crossing a port boundary is converted into a `wa-domain`
//! value here, before the agent sees it.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use wa_domain::PortResult;
use wa_domain::config::Settings;
use wa_domain::error::PortError;
use wa_domain::model::{
    ChatId, ChatKind, GroupInfo, Inbound, IncomingReplyContext, JobId, MessageId, Participant,
    ReactionRequest, Role, ScheduledSend, SendReceipt, SendRequest, SenderId, Timestamp,
};
use wa_domain::ports::{
    GroupMutator, GroupReader, InboundStream, MessageSink, ReactionSink, ScheduleSink,
};
use whatsrust::bridge::{
    BridgeConfig, BridgeState, PresenceEvent, WhatsAppBridge, WhatsAppInbound,
};
use whatsrust::bridge_events::BridgeEvent;
use whatsrust::outbound::{LinkPreview, OutboundOpKind, ReplyPayload, TextPayload};

use crate::observation::ObservationMapper;

/// A live bridge and the inbound channel it feeds.
pub struct WhatsAppTransport {
    bridge: Arc<WhatsAppBridge>,
    inbound: Mutex<mpsc::Receiver<WhatsAppInbound>>,
    presence: Mutex<mpsc::Receiver<PresenceEvent>>,
    events: Mutex<broadcast::Receiver<Arc<BridgeEvent>>>,
    observation: ObservationMapper,
    cancel: CancellationToken,
}

impl WhatsAppTransport {
    /// Start the bridge in the background. Pairing/connection continues
    /// asynchronously; use `state()` to observe progress.
    pub fn start(settings: &Settings) -> PortResult<Self> {
        // Presence is a real in-process bridge surface. Wiring it here keeps it
        // available as a typed observation source without a second session.
        let (presence_tx, presence_rx) = mpsc::channel(256);
        let config = bridge_config(settings, presence_tx);
        prepare_db_path(&config.db_path)?;

        let (tx, rx) = mpsc::channel(256);
        let cancel = CancellationToken::new();
        let bridge = WhatsAppBridge::start(config, tx, cancel.clone());
        let events = bridge.subscribe_events();

        Ok(Self {
            bridge: Arc::new(bridge),
            inbound: Mutex::new(rx),
            presence: Mutex::new(presence_rx),
            events: Mutex::new(events),
            observation: ObservationMapper::new(settings),
            cancel,
        })
    }

    pub fn state(&self) -> BridgeState {
        self.bridge.state()
    }

    pub fn is_connected(&self) -> bool {
        self.bridge.is_connected()
    }

    /// Stop accepting work. The agent's inbound loop wakes via `next()`.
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

    /// Typed perception surface. Currently used for binder-only job mapping;
    /// the legacy inbound path remains the live reasoning path until the gate
    /// is flipped in a later phase.
    pub fn observation(&self) -> &ObservationMapper {
        &self.observation
    }

    fn bind_job(&self, job: &JobId, chat: &ChatId) {
        if let Ok(raw_id) = job.as_str().parse::<i64>() {
            let chat_ref = self.observation.binder().chat_ref(chat.as_str());
            self.observation.binder().bind_job(raw_id, chat_ref);
        }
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

/// Convert one bridge event into a domain inbound. Non-text events (receipts,
/// reactions, polls, media without captions) are deliberately dropped: they are
/// not conversational input and must not reach the reasoner.
fn to_inbound(raw: &WhatsAppInbound) -> Option<Inbound> {
    let text = raw
        .text_body()
        .or_else(|| raw.caption())
        .unwrap_or_default()
        .trim()
        .to_owned();
    if text.is_empty() {
        return None;
    }

    let chat = ChatId::try_new(raw.jid.clone()).ok()?;
    let id = MessageId::try_new(raw.id.clone()).ok()?;
    let sender_value = if raw.sender.trim().is_empty() {
        raw.sender_raw.as_str()
    } else {
        raw.sender.as_str()
    };
    let sender = SenderId::try_new(sender_value).ok()?;

    Some(Inbound {
        id,
        chat,
        chat_kind: if raw.is_group {
            ChatKind::Group
        } else {
            ChatKind::Direct
        },
        sender,
        text,
        flags: wa_domain::model::MessageFlags {
            forwarded: raw.flags.is_forwarded,
            view_once: raw.flags.is_view_once,
            from_me: raw.is_from_me,
        },
        received_at: Timestamp::from_secs(raw.timestamp),
        reply_to: raw.reply_to.as_ref().map(|reply| IncomingReplyContext {
            has_quoted_message: !reply.stanza_id.trim().is_empty(),
            quoted_text: reply
                .quoted_text
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| text.chars().take(500).collect()),
        }),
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

fn text_payload(request: &SendRequest) -> PortResult<String> {
    let payload = TextPayload {
        text: request.text.clone(),
        mentions: request
            .mentions
            .iter()
            .map(|sender| sender.as_str().to_owned())
            .collect(),
        link_preview: request.preview.as_ref().map(|preview| LinkPreview {
            url: preview.url.clone(),
            title: Some(preview.title.clone()),
            description: Some(preview.description.clone()),
            thumbnail_b64: None,
        }),
    };
    serde_json::to_string(&payload)
        .map_err(|err| PortError::Invalid(format!("bad send payload: {err}")))
}

fn reply_payload(
    request: &SendRequest,
    target: &wa_domain::model::ReplyTarget,
) -> PortResult<String> {
    let payload = ReplyPayload {
        text: request.text.clone(),
        reply_to_id: target.message.as_str().to_owned(),
        reply_to_sender: group_participant_jid(request.chat.as_str(), target.sender.as_str()),
        mentions: request
            .mentions
            .iter()
            .map(|sender| sender.as_str().to_owned())
            .collect(),
        has_quoted_message: false,
    };
    serde_json::to_string(&payload)
        .map_err(|err| PortError::Invalid(format!("bad reply payload: {err}")))
}

fn job_id(raw: i64) -> PortResult<JobId> {
    JobId::try_new(raw.to_string()).map_err(|err| PortError::Backend(err.to_string()))
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn bridge_error(context: &str, err: impl std::fmt::Display) -> PortError {
    PortError::Backend(format!("{context}: {err}"))
}

#[async_trait]
impl InboundStream for WhatsAppTransport {
    async fn next(&self) -> PortResult<Option<Inbound>> {
        loop {
            let mut guard = self.inbound.lock().await;
            let raw = tokio::select! {
                _ = self.cancel.cancelled() => return Ok(None),
                message = guard.recv() => message,
            };
            drop(guard);

            let Some(raw) = raw else {
                return Err(PortError::Unavailable(
                    "WhatsApp inbound channel closed".to_owned(),
                ));
            };
            match to_inbound(&raw) {
                Some(inbound) => return Ok(Some(inbound)),
                None => tracing::debug!(kind = raw.content.kind(), "ignoring non-text inbound"),
            }
        }
    }
}

#[async_trait]
impl MessageSink for WhatsAppTransport {
    async fn send(&self, request: &SendRequest) -> PortResult<SendReceipt> {
        let job = if let Some(target) = &request.reply_to {
            // The bridge resolves the quoted message from its cache, so a
            // student's answer visibly anchors the tutor's feedback.
            let mentions: Vec<String> = request
                .mentions
                .iter()
                .map(|sender| sender.as_str().to_owned())
                .collect();
            let reply_sender = group_participant_jid(request.chat.as_str(), target.sender.as_str());
            let wa_id = self
                .bridge
                .send_reply_mentioned(
                    request.chat.as_str(),
                    target.message.as_str(),
                    &reply_sender,
                    &request.text,
                    &mentions,
                )
                .await
                .map_err(|err| bridge_error("enqueue reply", err))?;
            JobId::try_new(wa_id).map_err(|err| PortError::Backend(err.to_string()))?
        } else {
            let payload = text_payload(request)?;
            let queued = self
                .bridge
                .enqueue_op(request.chat.as_str(), OutboundOpKind::Text, &payload, None)
                .await
                .map_err(|err| bridge_error("enqueue text", err))?;
            job_id(queued)?
        };
        self.bind_job(&job, &request.chat);
        Ok(SendReceipt {
            job,
            accepted_at: Timestamp::from_secs(now_secs()),
        })
    }
}

#[async_trait]
impl ReactionSink for WhatsAppTransport {
    async fn react(&self, request: &ReactionRequest) -> PortResult<()> {
        let sender = request
            .sender
            .as_ref()
            .map(|sender| group_participant_jid(request.chat.as_str(), sender.as_str()));
        self.bridge
            .send_reaction(
                request.chat.as_str(),
                request.target.as_str(),
                sender.as_deref(),
                &request.emoji,
                request.target_is_from_me,
            )
            .await
            .map_err(|err| bridge_error("enqueue reaction", err))
    }
}

#[async_trait]
impl ScheduleSink for WhatsAppTransport {
    async fn send_at(&self, request: &SendRequest, at: Timestamp) -> PortResult<ScheduledSend> {
        let (kind, payload) = match &request.reply_to {
            Some(target) => (OutboundOpKind::Reply, reply_payload(request, target)?),
            None => (OutboundOpKind::Text, text_payload(request)?),
        };
        let queued = self
            .bridge
            .enqueue_op_at(request.chat.as_str(), kind, &payload, None, at.as_secs())
            .await
            .map_err(|err| bridge_error("enqueue scheduled message", err))?;
        let job = job_id(queued)?;
        self.bind_job(&job, &request.chat);
        Ok(ScheduledSend {
            job,
            request: request.clone(),
            at,
        })
    }
}

#[async_trait]
impl GroupReader for WhatsAppTransport {
    async fn info(&self, chat: &ChatId) -> PortResult<GroupInfo> {
        let info = self
            .bridge
            .get_group_info(chat.as_str())
            .await
            .map_err(|err| bridge_error("group metadata", err))?;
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
            .map_err(|err| bridge_error("revoke", err))
    }

    async fn remove(&self, chat: &ChatId, sender: &Participant) -> PortResult<()> {
        self.bridge
            .remove_participants(chat.as_str(), &[sender.id.as_str()])
            .await
            .map_err(|err| bridge_error("remove participant", err))?;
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
        result.map_err(|err| bridge_error("set role", err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn reply_payload_uses_full_group_participant_jid() {
        let request = SendRequest {
            chat: ChatId::try_new("120363414161396572@g.us").expect("valid chat"),
            text: "Answer".to_owned(),
            mentions: Vec::new(),
            preview: None,
            reply_to: Some(wa_domain::model::ReplyTarget {
                message: wa_domain::model::MessageId::try_new("MSG-1").expect("valid id"),
                sender: wa_domain::model::SenderId::try_new("2348106356842").expect("valid sender"),
            }),
        };
        let target = request.reply_to.as_ref().expect("reply target");
        let payload = reply_payload(&request, target).expect("payload");
        let value: serde_json::Value = serde_json::from_str(&payload).expect("json");
        assert_eq!(value["reply_to_sender"], "2348106356842@s.whatsapp.net");
    }

    #[test]
    fn text_inbound_maps_to_domain_without_bridge_types() {
        let inbound = to_inbound(&raw_text("Good morning class", true)).expect("text maps");
        assert_eq!(inbound.chat.as_str(), "120363414161396572@g.us");
        assert_eq!(inbound.sender.as_str(), "2349122627494@s.whatsapp.net");
        assert_eq!(inbound.text, "Good morning class");
        assert_eq!(inbound.chat_kind, ChatKind::Group);
        assert!(inbound.flags.forwarded);
        assert_eq!(inbound.received_at, Timestamp::from_secs(1_700_000_000));
    }

    #[test]
    fn inbound_reply_context_maps_without_exposing_raw_ids() {
        let mut raw = raw_text("Yes, that one", true);
        raw.reply_to = Some(BridgeReplyContext {
            stanza_id: "RAW_MESSAGE_ID".to_owned(),
            participant: Some("2349127019076@s.whatsapp.net".to_owned()),
            quoted_text: Some("Here is the lesson".to_owned()),
        });
        let inbound = to_inbound(&raw).expect("text maps");
        let reply = inbound.reply_to.expect("reply context survives mapping");
        assert!(reply.has_quoted_message);
        assert_eq!(reply.quoted_text.as_deref(), Some("Here is the lesson"));
        let encoded = serde_json::to_string(&reply).expect("reply context serializes");
        assert!(!encoded.contains("RAW_MESSAGE_ID"));
        assert!(!encoded.contains("2349127019076"));
    }

    #[test]
    fn non_text_events_never_reach_the_reasoner() {
        let mut raw = raw_text("ignored", true);
        raw.content = InboundContent::ReactionAdded {
            target_id: "target".to_owned(),
            emoji: "👍".to_owned(),
            target_sender: None,
        };
        assert!(to_inbound(&raw).is_none());
    }

    #[test]
    fn blank_text_is_dropped() {
        assert!(to_inbound(&raw_text("   ", true)).is_none());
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
}
