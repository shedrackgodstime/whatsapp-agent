//! Minimal durable-ish scheduler for the skeleton.
//!
//! It accepts `send_at` jobs and a `run` loop dispatches due jobs through a
//! `MessageSink`. Replacing this with `tokio-cron-scheduler` or Restate timers is
//! a change confined to this crate.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;
use wa_domain::PortResult;
use wa_domain::model::{JobId, ScheduledSend, SendReceipt, SendRequest, Timestamp};
use wa_domain::ports::{MessageSink, ScheduleSink};

#[derive(Debug, Default)]
pub struct IntervalScheduler {
    pending: Mutex<Vec<ScheduledSend>>,
}

impl IntervalScheduler {
    pub fn pending(&self) -> Vec<ScheduledSend> {
        self.pending.lock().expect("scheduler mutex").clone()
    }

    /// Drive due jobs until cancellation. `now` is injected so tests are exact.
    pub async fn run(
        &self,
        sink: &dyn MessageSink,
        clock: &dyn wa_domain::ports::Clock,
        tick: Duration,
        cancel: CancellationToken,
    ) {
        loop {
            if cancel.is_cancelled() {
                break;
            }
            tokio::time::sleep(tick).await;
            let now = clock.now();
            let due: Vec<ScheduledSend> = {
                let mut pending = self.pending.lock().expect("scheduler mutex");
                let mut due = Vec::new();
                pending.retain(|job| {
                    if job.at <= now {
                        due.push(job.clone());
                        false
                    } else {
                        true
                    }
                });
                due
            };
            for job in due {
                match sink.send(&job.request).await {
                    Ok(_) => tracing::info!(job = %job.job, "scheduled message sent"),
                    Err(err) => tracing::warn!(job = %job.job, %err, "scheduled send failed"),
                }
            }
        }
    }
}

#[async_trait]
impl ScheduleSink for IntervalScheduler {
    async fn send_at(&self, request: &SendRequest, at: Timestamp) -> PortResult<ScheduledSend> {
        let mut pending = self.pending.lock().expect("scheduler mutex");
        let job = ScheduledSend {
            job: JobId::try_new(format!("sched-{}", pending.len() + 1))
                .expect("generated id is valid"),
            request: request.clone(),
            at,
        };
        pending.push(job.clone());
        Ok(job)
    }
}

/// Helper for the composition root: a receipt for a dispatched job.
#[allow(dead_code)]
pub fn accepted_receipt(job: JobId, at: Timestamp) -> SendReceipt {
    SendReceipt {
        job,
        accepted_at: at,
    }
}
