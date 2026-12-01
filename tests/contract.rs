use phasecompass::clock::{ClockConfig, ClockEvidence, DisciplinedClock};
use phasecompass::correlate::TimestampSample;
use phasecompass::lab::run_scenario;
use phasecompass::servo::{AdjustmentKind, Estimate};
use phasecompass::trace::{migrate_v1_to_v2, TraceEvent, TraceReader, TraceVersion, TraceWriter};
use phasecompass::trigger::{CalibrationTrigger, TriggerOutcome, TriggerReceipt, TriggerStatus};
use phasecompass::{ClockDomain, ExchangeKey, LockState, SourceId, Timestamp};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("phasecompass-contract-{name}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()))
}

#[test]
fn v1_to_v2_keeps_all_timestamp_values() {
    let input = temp("v1");
    let output = temp("v2");
    let sample = TimestampSample {
        key: ExchangeKey { source: SourceId::ZERO, domain: 0, sequence: 65535, epoch: 0 },
        timestamp_domain: ClockDomain::Simulated,
        t1_master_send: -100, t2_local_receive: 25, t3_local_send: 400, t4_master_receive: 505,
        sync_correction_ns: 4, delay_correction_ns: 7, offset_ns: 8, mean_path_delay_ns: 9, completed_at_ns: 600,
    };
    let mut writer = TraceWriter::create(&input, TraceVersion::V1).unwrap();
    writer.append(&TraceEvent::Sample(sample)).unwrap();
    writer.flush_durable().unwrap();
    migrate_v1_to_v2(&input, &output, SourceId::from_u64(44), 12).unwrap();
    let records = TraceReader::open(&output).unwrap().read_all().unwrap();
    let TraceEvent::Sample(actual) = records[0].event else { panic!() };
    assert_eq!((actual.t1_master_send, actual.t2_local_receive, actual.t3_local_send, actual.t4_master_receive), (-100, 25, 400, 505));
    assert_eq!(actual.key.source, SourceId::from_u64(44));
    assert_eq!(actual.key.epoch, 12);
    let _ = std::fs::remove_file(input); let _ = std::fs::remove_file(output);
}

#[test]
fn clock_evidence_is_bound_to_published_revision() {
    let domain = ClockDomain::Simulated;
    let mut clock = DisciplinedClock::new(domain, ClockConfig::default());
    let estimate = Estimate { revision: 17, source: SourceId::from_u64(3), election_epoch: 4, offset_ns: 200,
        mean_path_delay_ns: 100, frequency_ppb: 10, error_bound_ns: 50, state: LockState::Locked,
        adjustment: AdjustmentKind::Step, sample_time_ns: 1_000 };
    clock.publish(estimate, Timestamp::new(domain, 1_000)).unwrap();
    let evidence = clock.read(Timestamp::new(domain, 2_000)).unwrap();
    assert_eq!(evidence.estimate_revision, 17);
    assert_eq!(evidence.source, SourceId::from_u64(3));
    assert_eq!(evidence.election_epoch, 4);
}

fn replayed_receipts(path: &std::path::Path) -> Vec<TriggerReceipt> {
    TraceReader::open(path).unwrap().read_all().unwrap().into_iter().filter_map(|record| match record.event {
        TraceEvent::Trigger(receipt) => Some(receipt),
        _ => None,
    }).collect()
}

#[test]
fn trigger_receipt_survives_replay_and_restart() {
    let path = temp("trigger");
    let report = run_scenario("calibration-trigger", Some(&path)).unwrap();
    let live = report.trigger.expect("the scenario must reach a terminal state");
    assert_eq!(live.outcome, TriggerOutcome::Triggered);
    // The receipt proves arrival: the stored lower bound reaches the target.
    assert!(live.lower_bound_ns >= live.spec.target_ns);
    assert!(live.verify());

    // Replay: the trace holds exactly one receipt, identical to the live one.
    let stored = replayed_receipts(&path);
    assert_eq!(stored, vec![live.clone()]);

    // Restart: the recovered trigger keeps the original evidence and never
    // produces a second terminal state, even for later or wider evidence.
    let mut restored = CalibrationTrigger::restore(live.clone()).unwrap();
    let mut later = live.decided_at;
    later.corrected_ns = live.spec.deadline_ns.saturating_add(1);
    later.error_bound_ns = u64::MAX;
    later.estimate_revision = live.decided_at.estimate_revision + 100;
    assert_eq!(restored.poll(&later), TriggerStatus::Terminal(live.clone()));
    assert_eq!(restored.receipt(), Some(&live));
    let _ = std::fs::remove_file(path);
}

#[test]
fn overdue_receipt_proves_the_wait_ended_without_premature_trigger() {
    let path = temp("overdue");
    let report = run_scenario("calibration-overdue", Some(&path)).unwrap();
    let receipt = report.trigger.expect("the scenario must reach a terminal state");
    assert_eq!(receipt.outcome, TriggerOutcome::Overdue);
    assert!(receipt.verify());
    // The deadline arrived while arrival was still unprovable...
    assert!(receipt.decided_at.corrected_ns >= receipt.spec.deadline_ns);
    assert!(receipt.lower_bound_ns < receipt.spec.target_ns);
    // ...even though the nominal corrected clock had long passed the target:
    // the holdover-widened error range held the lower bound below it.
    assert!(receipt.decided_at.corrected_ns > receipt.spec.target_ns);
    assert_eq!(receipt.decided_at.state, LockState::Holdover);
    assert!(receipt.decided_at.error_bound_ns >= 500_000_000);
    // No earlier clock reading in this run ever proved arrival.
    assert!(report.clock_reads.iter().all(|read| read.corrected_ns.saturating_sub(read.error_bound_ns as i64) < receipt.spec.target_ns));

    // Exactly one terminal record exists, and a restored trigger cannot
    // flip the overdue verdict into a late trigger.
    let stored = replayed_receipts(&path);
    assert_eq!(stored, vec![receipt.clone()]);
    let mut restored = CalibrationTrigger::restore(receipt.clone()).unwrap();
    let mut proof = receipt.decided_at;
    proof.error_bound_ns = 0;
    assert_eq!(restored.poll(&proof), TriggerStatus::Terminal(receipt));
    let _ = std::fs::remove_file(path);
}
