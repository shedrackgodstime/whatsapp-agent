//! Side-effect-free transport used by the skeleton and by tests.
//!
//! The live adapter will wrap `whatsrust::bridge::WhatsAppBridge` behind exactly
//! the same ports. See `docs/adr/0008-whatsapp-transport-adapter.md`.

use std::sync::Mutex;

use async_trait::async_trait;
use wa_domain::PortResult;
use wa_domain::model::{
    ChatId, GroupInfo, Inbound, JobId, MessageId, Participant, ReactionRequest, Role,
    ScheduledSend, SendReceipt, SendRequest, Timestamp,
};
use wa_domain::ports::{
    GroupMutator, GroupReader, InboundStream, MessageSink, ReactionSink, ScheduleSink,
};

#[derive(Debug, Default)]
struct Inner {
    inbox: Vec<Inbound>,
    sent: Vec<SendRequest>,
    scheduled: Vec<ScheduledSend>,
    revoked: Vec<MessageId>,
    removed: Vec<Participant>,
    reacted: Vec<ReactionRequest>,
}

#[derive(Debug, Default)]
pub struct DryRunTransport {
    inner: Mutex<Inner>,
}

impl DryRunTransport {
    /// Push a synthetic inbound message for an end-to-end wiring test.
    pub fn inject(&self, message: Inbound) {
        self.inner
            .lock()
            .expect("transport mutex")
            .inbox
            .push(message);
    }

    pub fn sent(&self) -> Vec<SendRequest> {
        self.inner.lock().expect("transport mutex").sent.clone()
    }

    pub fn scheduled(&self) -> Vec<ScheduledSend> {
        self.inner
            .lock()
            .expect("transport mutex")
            .scheduled
            .clone()
    }

    pub fn revoked(&self) -> Vec<MessageId> {
        self.inner.lock().expect("transport mutex").revoked.clone()
    }

    pub fn removed(&self) -> Vec<Participant> {
        self.inner.lock().expect("transport mutex").removed.clone()
    }

    pub fn reacted(&self) -> Vec<ReactionRequest> {
        self.inner.lock().expect("transport mutex").reacted.clone()
    }
}

#[async_trait]
impl InboundStream for DryRunTransport {
    async fn next(&self) -> PortResult<Option<Inbound>> {
        Ok(self.inner.lock().expect("transport mutex").inbox.pop())
    }
}

#[async_trait]
impl MessageSink for DryRunTransport {
    async fn send(&self, request: &SendRequest) -> PortResult<SendReceipt> {
        let mut inner = self.inner.lock().expect("transport mutex");
        inner.sent.push(request.clone());
        Ok(SendReceipt {
            job: JobId::try_new(format!("dry-{}", inner.sent.len()))
                .expect("generated id is valid"),
            accepted_at: Timestamp::from_secs(0),
        })
    }
}

#[async_trait]
impl ReactionSink for DryRunTransport {
    async fn react(&self, request: &ReactionRequest) -> PortResult<()> {
        self.inner
            .lock()
            .expect("transport mutex")
            .reacted
            .push(request.clone());
        Ok(())
    }
}

#[async_trait]
impl ScheduleSink for DryRunTransport {
    async fn send_at(&self, request: &SendRequest, at: Timestamp) -> PortResult<ScheduledSend> {
        let mut inner = self.inner.lock().expect("transport mutex");
        let scheduled = ScheduledSend {
            job: JobId::try_new(format!("dry-sched-{}", inner.scheduled.len() + 1))
                .expect("generated id is valid"),
            request: request.clone(),
            at,
        };
        inner.scheduled.push(scheduled.clone());
        Ok(scheduled)
    }
}

#[async_trait]
impl GroupReader for DryRunTransport {
    async fn info(&self, chat: &ChatId) -> PortResult<GroupInfo> {
        Ok(GroupInfo {
            chat: chat.clone(),
            subject: "dry-run group".to_owned(),
            participants: Vec::new(),
        })
    }
}

#[async_trait]
impl GroupMutator for DryRunTransport {
    async fn revoke(&self, _chat: &ChatId, message: &MessageId) -> PortResult<()> {
        self.inner
            .lock()
            .expect("transport mutex")
            .revoked
            .push(message.clone());
        Ok(())
    }

    async fn remove(&self, _chat: &ChatId, sender: &Participant) -> PortResult<()> {
        self.inner
            .lock()
            .expect("transport mutex")
            .removed
            .push(sender.clone());
        Ok(())
    }

    async fn set_role(&self, _chat: &ChatId, _sender: &Participant, _role: Role) -> PortResult<()> {
        Ok(())
    }
}
