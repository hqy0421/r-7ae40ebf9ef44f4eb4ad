# PhaseCompass

PhaseCompass is a PTP-style clock discipline laboratory for a closed loopback network. It pairs two-way packet timestamps, elects a primary time source, estimates offset, path delay and frequency error, then exposes a monotonic corrected clock with an explicit error bound. Binary captures retain enough identity and decision evidence to reproduce source changes and estimator results.

The product has six production responsibilities under `src/`: `wire`, `elect`, `correlate`, `servo`, `clock` and `trace`, plus the `trigger` state machine for calibration-time deadlines. `lab` connects them for deterministic scenarios. The UDP binary uses the same wire codec on a real non-privileged loopback socket.

## Build and test

```bash
cargo test --all-targets
cargo build --release --locked
```

The author verification runs these commands in the pinned remote Linux Docker environment. The repository has no third-party Rust dependencies.

## Deterministic scenarios

```bash
cargo run --bin phasecompass-lab -- baseline --trace /tmp/baseline.pccap
cargo run --bin phasecompass-lab -- delay-step --trace /tmp/delay-step.pccap
cargo run --bin phasecompass-lab -- source-failover --trace /tmp/failover.pccap
cargo run --bin phasecompass-lab -- sequence-wrap
cargo run --bin phasecompass-lab -- calibration-trigger --trace /tmp/trigger.pccap
cargo run --bin phasecompass-lab -- calibration-overdue --trace /tmp/overdue.pccap
cargo run --bin phasecompass-lab -- inspect /tmp/failover.pccap
cargo run --bin phasecompass-lab -- replay /tmp/failover.pccap
```

`delay-step` injects a single path-delay spike and keeps the raw sample while the servo rejects it. `source-failover` lets the primary expire, advances the election epoch and reacquires using a backup with a different phase and rate. `sequence-wrap` covers overlapping 16-bit sequence values without using the sequence alone as identity.

## Calibration trigger receipts

An experiment control program arms a trigger with a calibration-time target and a latest wait deadline, both in the corrected timescale. The trigger polls clock evidence and reaches exactly one terminal state:

- **Triggered** — only when the *lower* bound of the clock error range (`corrected_ns - error_bound_ns`) reaches the target, so arrival is provable rather than nominal.
- **Overdue** — when the corrected clock reaches the deadline while arrival is still unprovable.

Every poll re-evaluates the current evidence, so when reselection or holdover widens the error bound, a judgment formed under an older, narrower bound cannot fire early. The terminal receipt is latched once, appended to the trace once, and binds the deciding evidence (estimate revision, source, election epoch, lock state). After a restart, `CalibrationTrigger::restore` recovers the terminal state from the persisted receipt; a receipt whose stored evidence does not justify its outcome is rejected. Replays and queries re-derive the verdict from the stored evidence alone:

```bash
cargo run --bin phasecompass-lab -- calibration-trigger --trace /tmp/trigger.pccap
cargo run --bin phasecompass-lab -- trigger-query /tmp/trigger.pccap
```

`calibration-trigger` locks to the primary and fires when the lower bound provably reaches the target. `calibration-overdue` loses the primary, lets holdover widen the error range past the point where the nominal clock crosses the target, and ends overdue at the deadline.

## v1 stock capture and migration

The v1 format stores fixed-source timestamp samples. It intentionally has no election, decision or clock-evidence records. Generate a native v1 stock file and migrate it without changing the four raw timestamps:

```bash
cargo run --bin phasecompass-lab -- make-v1 fixtures/v1-primary.pccap
cargo run --bin phasecompass-lab -- migrate-v1 fixtures/v1-primary.pccap /tmp/v2.pccap 0102030405060708 1
cargo run --bin phasecompass-lab -- replay /tmp/v2.pccap
```

The migration assigns the supplied source and election epoch. It does not infer those values from packet arrival order.

## Real loopback UDP

In one process, bind a non-privileged master port:

```bash
cargo run --bin phasecompass-udp -- master 127.0.0.1:43190
```

Then send a probe from another process:

```bash
cargo run --bin phasecompass-udp -- probe 127.0.0.1:43190
```

The exchange prints decoded request and response frames. It does not set the host clock, open a raw socket or contact an external service.

## Trace recovery

Each capture has a versioned file header and length-delimited CRC-protected records. `inspect` reports the last valid record boundary. The library recovery API truncates only a partial tail and never silently skips a checksum failure in a complete record.

