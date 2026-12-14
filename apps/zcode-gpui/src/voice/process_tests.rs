use super::*;

#[test]
#[ignore = "needs an audio output and the pinned model or network access; waits for idle unload"]
fn real_worker_unloads_and_reloads_after_idle() {
    use futures::StreamExt;

    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let worker = Worker::spawn(1, tx).expect("spawn desktop voice worker");
    let settings = VoiceSettings {
        volume: 0.0,
        ..Default::default()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let start = Instant::now();
        for id in 1..=2 {
            assert!(worker.enqueue(SpeechLine::new(1, id, "Hello.", &settings)));
            let mut expected = VecDeque::from([
                WorkerEvent::Loading,
                WorkerEvent::Ready,
                WorkerEvent::Started(id),
                WorkerEvent::Spoken(id),
            ]);
            if id == 1 {
                expected.push_back(WorkerEvent::Unloaded);
            }
            let deadline =
                tokio::time::Instant::now() + Duration::from_secs(if id == 1 { 180 } else { 60 });
            while let Some(next) = expected.front() {
                let (generation, event) = tokio::time::timeout_at(deadline, rx.next())
                    .await
                    .unwrap_or_else(|_| panic!("timed out waiting for {next:?}"))
                    .expect("worker disconnected");
                eprintln!("{:?} line {id}: {event:?}", start.elapsed());
                assert_eq!(generation, 1);
                if matches!(event, WorkerEvent::Downloading(_)) {
                    assert_eq!(id, 1, "idle reload must reuse the cache");
                    assert_eq!(*next, WorkerEvent::Ready);
                    continue;
                }
                assert_eq!(event, *next);
                assert!(event != WorkerEvent::Unloaded || start.elapsed() >= IDLE_UNLOAD);
                expected.pop_front();
            }
        }
    });
}

fn line(id: u64) -> SpeechLine {
    let settings = crate::shared::voice_settings::VoiceSettings::default();
    SpeechLine::new(1, id, "Test.", &settings)
}

#[test]
fn overflow_drops_only_the_oldest_waiter_and_preserves_fifo() {
    let mut worker = WorkerState::default();
    let now = std::time::Instant::now();
    assert_eq!(worker.enqueue(line(1)), None);
    assert_eq!(worker.take_next().unwrap().id, 1);
    for id in 2..=4 {
        assert_eq!(worker.enqueue(line(id)), None);
    }
    assert_eq!(worker.enqueue(line(5)), Some((1, WorkerEvent::Dropped(2))));
    assert!(worker.take_next().is_none());
    assert_eq!(worker.finish(1, 1, now), Some((1, WorkerEvent::Spoken(1))));
    for id in 3..=5 {
        assert_eq!(worker.take_next().unwrap().id, id);
        assert_eq!(
            worker.finish(1, id, now),
            Some((1, WorkerEvent::Spoken(id)))
        );
    }
    assert!(worker.take_next().is_none());
}

#[test]
fn stop_interrupts_playback_before_returning_and_drops_each_line_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut worker = WorkerState::default();
    let now = std::time::Instant::now();
    let interrupted = Arc::new(AtomicBool::new(false));
    let flag = interrupted.clone();
    assert_eq!(worker.enqueue(line(1)), None);
    assert_eq!(worker.take_next().unwrap().id, 1);
    assert!(worker.start_playback(1, 1, move || flag.store(true, Ordering::SeqCst)));
    assert_eq!(worker.enqueue(line(2)), None);
    assert_eq!(worker.enqueue(line(3)), None);

    let dropped = worker.stop(now);
    assert!(interrupted.load(Ordering::SeqCst));
    assert_eq!(dropped.len(), 3);
    for id in 1..=3 {
        assert!(dropped.contains(&(1, WorkerEvent::Dropped(id))));
    }
    assert!(worker.take_next().is_none());
    assert!(worker.stop(now).is_empty());
    let mut fresh = line(1);
    fresh.generation = 2;
    assert_eq!(worker.enqueue(fresh), None);
    assert_eq!(worker.take_next().unwrap().generation, 2);
    assert_eq!(worker.finish(1, 1, now), None);
    assert_eq!(worker.finish(2, 1, now), Some((2, WorkerEvent::Spoken(1))));
}

#[test]
fn stop_during_synthesis_prevents_late_playback() {
    let mut worker = WorkerState::default();
    let now = std::time::Instant::now();
    assert_eq!(worker.enqueue(line(1)), None);
    assert_eq!(worker.take_next().unwrap().id, 1);
    assert_eq!(worker.stop(now), vec![(1, WorkerEvent::Dropped(1))]);
    assert!(!worker.start_playback(1, 1, || {}));
    assert_eq!(worker.finish(1, 1, now), None);
}

#[test]
fn idle_unload_is_due_once_thirty_seconds_after_the_last_line() {
    use std::time::{Duration, Instant};

    let mut worker = WorkerState::default();
    let start = Instant::now();
    let finish = start + Duration::from_secs(60);
    let due = finish + Duration::from_secs(30);
    assert_eq!(worker.enqueue(line(1)), None);
    assert_eq!(worker.take_next().unwrap().id, 1);
    assert!(!worker.take_idle_unload(finish));
    assert_eq!(
        worker.finish(1, 1, finish),
        Some((1, WorkerEvent::Spoken(1)))
    );
    assert!(!worker.take_idle_unload(due - Duration::from_millis(1)));
    assert_eq!(worker.enqueue(line(2)), None);
    assert!(!worker.take_idle_unload(due));
    assert_eq!(worker.take_next().unwrap().id, 2);
    assert!(!worker.take_idle_unload(due));
    assert_eq!(worker.finish(1, 2, due), Some((1, WorkerEvent::Spoken(2))));
    let reset_due = due + Duration::from_secs(30);
    assert!(!worker.take_idle_unload(reset_due - Duration::from_millis(1)));
    assert!(worker.take_idle_unload(reset_due));
    assert!(!worker.take_idle_unload(reset_due));
    assert_eq!(worker.enqueue(line(3)), None);
    assert_eq!(worker.take_next().unwrap().id, 3);
}
