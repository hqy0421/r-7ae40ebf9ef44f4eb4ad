use phasecompass::lab::{run_scenario, write_v1_sample};
use phasecompass::trace::{inspect, migrate_v1_to_v2, TraceEvent, TraceReader};
use phasecompass::trigger::TriggerReceipt;
use phasecompass::SourceId;
use std::path::PathBuf;

fn usage() {
    eprintln!("usage:\n  phasecompass-lab <baseline|delay-step|source-failover|sequence-wrap|calibration-trigger|calibration-overdue> [--trace FILE]\n  phasecompass-lab make-v1 FILE\n  phasecompass-lab inspect FILE\n  phasecompass-lab replay FILE\n  phasecompass-lab trigger-query FILE\n  phasecompass-lab migrate-v1 INPUT OUTPUT SOURCE_HEX EPOCH");
}

fn main() {
    if let Err(error) = run() { eprintln!("phasecompass-lab: {error}"); std::process::exit(1); }
}

fn run() -> phasecompass::Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else { usage(); std::process::exit(2) };
    match command.as_str() {
        "baseline" | "delay-step" | "source-failover" | "sequence-wrap" | "calibration-trigger" | "calibration-overdue" => {
            let mut trace = None;
            while let Some(arg) = args.next() {
                if arg == "--trace" { trace = args.next().map(PathBuf::from); } else { usage(); std::process::exit(2); }
            }
            let report = run_scenario(&command, trace.as_deref())?;
            print!("{}", report.render());
        }
        "make-v1" => {
            let path = PathBuf::from(args.next().unwrap_or_else(|| { usage(); std::process::exit(2) }));
            println!("wrote {} v1 records to {}", write_v1_sample(&path)?, path.display());
        }
        "inspect" => {
            let path = PathBuf::from(args.next().unwrap_or_else(|| { usage(); std::process::exit(2) }));
            let report = inspect(&path)?;
            println!("valid_records={} valid_bytes={} truncated_at={:?} checksum_error_at={:?}", report.valid_records, report.valid_bytes, report.truncated_at, report.checksum_error_at);
        }
        "replay" => {
            let path = PathBuf::from(args.next().unwrap_or_else(|| { usage(); std::process::exit(2) }));
            let reader = TraceReader::open(&path)?;
            let version = reader.version();
            let records = reader.read_all()?;
            println!("version={version:?} records={}", records.len());
            for record in records { println!("offset={} event={:?}", record.offset, record.event); }
        }
        "trigger-query" => {
            let path = PathBuf::from(args.next().unwrap_or_else(|| { usage(); std::process::exit(2) }));
            let records = TraceReader::open(&path)?.read_all()?;
            let receipts: Vec<&TriggerReceipt> = records.iter().filter_map(|record| match &record.event {
                TraceEvent::Trigger(receipt) => Some(receipt),
                _ => None,
            }).collect();
            match receipts.as_slice() {
                [] => println!("trigger_status=pending receipts=0"),
                [receipt] => println!(
                    "trigger_status=terminal outcome={:?} target_ns={} deadline_ns={} lower_bound_ns={} corrected_ns={} error_ns={} revision={} source={} epoch={} state={:?} raw_ns={} verified={}",
                    receipt.outcome, receipt.spec.target_ns, receipt.spec.deadline_ns, receipt.lower_bound_ns,
                    receipt.decided_at.corrected_ns, receipt.decided_at.error_bound_ns, receipt.decided_at.estimate_revision,
                    receipt.decided_at.source, receipt.decided_at.election_epoch, receipt.decided_at.state,
                    receipt.decided_at.raw.nanos, receipt.verify()),
                many => {
                    println!("trigger_status=corrupt receipts={} (terminal state must be unique)", many.len());
                    for receipt in many { println!("receipt={receipt:?} verified={}", receipt.verify()); }
                }
            }
        }
        "migrate-v1" => {
            let input = PathBuf::from(args.next().unwrap_or_else(|| { usage(); std::process::exit(2) }));
            let output = PathBuf::from(args.next().unwrap_or_else(|| { usage(); std::process::exit(2) }));
            let source_text = args.next().unwrap_or_else(|| { usage(); std::process::exit(2) });
            let source = u64::from_str_radix(source_text.trim_start_matches("0x"), 16)
                .map_err(|_| phasecompass::Error::InvalidData("invalid source hex".into()))?;
            let epoch: u64 = args.next().unwrap_or_else(|| { usage(); std::process::exit(2) }).parse()
                .map_err(|_| phasecompass::Error::InvalidData("invalid epoch".into()))?;
            println!("migrated {} records", migrate_v1_to_v2(input, output, SourceId::from_u64(source), epoch)?);
        }
        _ => { usage(); std::process::exit(2); }
    }
    Ok(())
}
