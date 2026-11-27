#![cfg(feature = "interval")]

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use wa_contracts::schedule_contract;
use wa_domain::fakes::{FixedClock, RecordingTransport, sample_request};
use wa_domain::model::Timestamp;
use wa_domain::ports::{Clock, ScheduleSink};
use wa_scheduler::IntervalScheduler;

#[tokio::test]
async fn interval_scheduler_passes_contract() {
    let scheduler = IntervalScheduler::default();
    schedule_contract(&scheduler, &sample_request()).await;
    assert_eq!(scheduler.pending().len(), 1);
}

#[tokio::test]
async fn due_jobs_are_dispatched() {
    let scheduler = Arc::new(IntervalScheduler::default());
    let sink = Arc::new(RecordingTransport::default());
    let clock = Arc::new(FixedClock(Timestamp::from_secs(1_700_000_000)));
    let cancel = CancellationToken::new();

    let request =
        wa_domain::model::SendRequest::try_new(sample_request().inbound.chat, "due lesson")
            .expect("valid");
    scheduler
        .send_at(&request, clock.now())
        .await
        .expect("schedule");

    let task_scheduler = Arc::clone(&scheduler);
    let task_sink = Arc::clone(&sink);
    let task_clock = Arc::clone(&clock);
    let task_cancel = cancel.clone();
    let driver = tokio::spawn(async move {
        let clock_ref: &dyn Clock = task_clock.as_ref();
        task_scheduler
            .run(
                task_sink.as_ref(),
                clock_ref,
                Duration::from_millis(5),
                task_cancel,
            )
            .await;
    });

    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel.cancel();
    let _ = driver.await;
    assert_eq!(sink.sent().len(), 1);
}
