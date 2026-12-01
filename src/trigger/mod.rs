//! Calibration-time trigger with a durable, queryable receipt.
//!
//! An experiment control program arms a [`CalibrationTrigger`] with a
//! calibration-time target and a latest-wait deadline, both expressed in the
//! corrected (calibration) timescale.  The trigger is fed [`ClockEvidence`]
//! readings and reaches exactly one terminal state:
//!
//! * **Triggered** — the *lower* bound of the calibration-time error range
//!   (`corrected_ns - error_bound_ns`) reached the target.  Only the lower
//!   bound proves arrival; the nominal corrected reading never can.
//! * **Overdue** — the corrected clock reached the deadline while arrival was
//!   still unproven.
//!
//! Every poll re-evaluates the *current* evidence, so when source reselection
//! or holdover widens the error bound, a judgment formed under an older,
//! narrower bound cannot fire early.  The terminal state is latched exactly
//! once; the resulting [`TriggerReceipt`] binds the deciding evidence
//! (estimate revision, source, election epoch, lock state) so restarts and
//! trace replays preserve the original proof instead of re-deciding.

use crate::clock::ClockEvidence;
use crate::error::{Error, Result};

/// Control-program inputs: when the calibration time must provably reach, and
/// the latest moment the program is willing to wait for that proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TriggerSpec {
    /// Calibration-time target in corrected nanoseconds.
    pub target_ns: i64,
    /// Latest wait moment in corrected nanoseconds.
    pub deadline_ns: i64,
}

/// The single terminal outcome of a trigger.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TriggerOutcome {
    /// The lower bound of the error range reached the target.
    Triggered,
    /// The deadline arrived while arrival was still unproven.
    Overdue,
}

impl TriggerOutcome {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Triggered => 0,
            Self::Overdue => 1,
        }
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Triggered),
            1 => Some(Self::Overdue),
            _ => None,
        }
    }
}

/// Durable, queryable proof of the terminal decision.
///
/// The receipt embeds the spec and the full deciding evidence so that a
/// replayed or restarted control program can audit the decision without
/// trusting any volatile state: [`TriggerReceipt::verify`] re-derives the
/// outcome from the stored evidence alone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TriggerReceipt {
    pub spec: TriggerSpec,
    pub outcome: TriggerOutcome,
    /// The clock evidence that justified the terminal state.
    pub decided_at: ClockEvidence,
    /// `decided_at.corrected_ns - decided_at.error_bound_ns`, stored so the
    /// proof is self-contained.
    pub lower_bound_ns: i64,
}

impl TriggerReceipt {
    /// Re-derive the terminal decision from the stored evidence.  A receipt
    /// is valid only if the stored lower bound matches the evidence and the
    /// stored outcome is exactly what the decision rule produces for it.
    pub fn verify(&self) -> bool {
        self.lower_bound_ns == lower_bound(&self.decided_at)
            && decide(&self.spec, &self.decided_at) == Some(self.outcome)
    }
}

/// Queryable trigger state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TriggerStatus {
    /// No terminal condition holds yet; keep feeding evidence.
    Pending,
    /// Terminal state, produced exactly once and never revised.
    Terminal(TriggerReceipt),
}

/// Arms a trigger spec and latches its single terminal state.
pub struct CalibrationTrigger {
    spec: TriggerSpec,
    terminal: Option<TriggerReceipt>,
}

impl CalibrationTrigger {
    pub fn new(spec: TriggerSpec) -> Self {
        Self { spec, terminal: None }
    }

    /// Recover the terminal state after a restart from a previously persisted
    /// receipt.  The receipt must justify itself (`verify`); a forged or
    /// corrupted receipt is rejected instead of being resurrected.
    pub fn restore(receipt: TriggerReceipt) -> Result<Self> {
        if !receipt.verify() {
            return Err(Error::InvalidData("trigger receipt evidence does not justify its outcome".into()));
        }
        Ok(Self { spec: receipt.spec, terminal: Some(receipt) })
    }

    pub fn spec(&self) -> TriggerSpec {
        self.spec
    }

    /// Evaluate one fresh clock reading.  Once terminal, every further poll
    /// returns the original receipt unchanged, regardless of new evidence.
    pub fn poll(&mut self, evidence: &ClockEvidence) -> TriggerStatus {
        if let Some(receipt) = &self.terminal {
            return TriggerStatus::Terminal(receipt.clone());
        }
        if let Some(outcome) = decide(&self.spec, evidence) {
            let receipt = TriggerReceipt {
                spec: self.spec,
                outcome,
                decided_at: *evidence,
                lower_bound_ns: lower_bound(evidence),
            };
            self.terminal = Some(receipt.clone());
            return TriggerStatus::Terminal(receipt);
        }
        TriggerStatus::Pending
    }

    pub fn status(&self) -> TriggerStatus {
        match &self.terminal {
            Some(receipt) => TriggerStatus::Terminal(receipt.clone()),
            None => TriggerStatus::Pending,
        }
    }

    /// The terminal receipt, if the trigger has fired or expired.
    pub fn receipt(&self) -> Option<&TriggerReceipt> {
        self.terminal.as_ref()
    }
}

/// Lower bound of the calibration-time error range: the earliest instant the
/// true calibration time can still be, given this evidence.
fn lower_bound(evidence: &ClockEvidence) -> i64 {
    evidence
        .corrected_ns
        .saturating_sub(evidence.error_bound_ns.min(i64::MAX as u64) as i64)
}

/// The terminal decision for one evidence reading, or `None` while waiting.
/// A proof of arrival wins over a coincident deadline: overdue is returned
/// only when arrival is *still unprovable* at the latest wait moment.
fn decide(spec: &TriggerSpec, evidence: &ClockEvidence) -> Option<TriggerOutcome> {
    if lower_bound(evidence) >= spec.target_ns {
        return Some(TriggerOutcome::Triggered);
    }
    if evidence.corrected_ns >= spec.deadline_ns {
        return Some(TriggerOutcome::Overdue);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ClockDomain, LockState, SourceId, Timestamp};

    fn evidence(corrected: i64, error: u64, revision: u64) -> ClockEvidence {
        ClockEvidence {
            raw: Timestamp::new(ClockDomain::Simulated, corrected),
            corrected_ns: corrected,
            error_bound_ns: error,
            estimate_revision: revision,
            source: SourceId::from_u64(1),
            election_epoch: 1,
            state: LockState::Locked,
        }
    }

    fn spec() -> TriggerSpec {
        TriggerSpec { target_ns: 1_000, deadline_ns: 100_000 }
    }

    #[test]
    fn only_the_lower_bound_can_trigger() {
        let mut trigger = CalibrationTrigger::new(spec());
        // Nominal corrected time is far past the target, but the error range
        // still straddles it: arrival is not provable.
        assert_eq!(trigger.poll(&evidence(1_500, 600, 1)), TriggerStatus::Pending);
        // Lower bound exactly at the target proves arrival.
        let status = trigger.poll(&evidence(1_600, 600, 2));
        let TriggerStatus::Terminal(receipt) = status else { panic!("must trigger") };
        assert_eq!(receipt.outcome, TriggerOutcome::Triggered);
        assert_eq!(receipt.lower_bound_ns, 1_000);
        assert_eq!(receipt.decided_at.estimate_revision, 2);
        assert!(receipt.verify());
    }

    #[test]
    fn widened_error_from_reselection_or_holdover_never_fires_early() {
        let mut trigger = CalibrationTrigger::new(spec());
        assert_eq!(trigger.poll(&evidence(950, 100, 1)), TriggerStatus::Pending);
        // Holdover begins: the corrected clock keeps advancing past the
        // target, but the widened error range swallows the proof.  The old
        // narrow-bound judgment must not carry over.
        let mut holdover = evidence(1_400, 500, 2);
        holdover.state = LockState::Holdover;
        assert_eq!(trigger.poll(&holdover), TriggerStatus::Pending);
        // Reselection to a new source/epoch with an even wider bound: still
        // pending, and still no replay of the stale judgment.
        let mut reselected = evidence(1_800, 900, 3);
        reselected.source = SourceId::from_u64(2);
        reselected.election_epoch = 2;
        assert_eq!(trigger.poll(&reselected), TriggerStatus::Pending);
        // Only when the *current* lower bound reaches the target may it fire,
        // and the receipt binds the evidence that actually proved it.
        let mut proof = evidence(2_500, 900, 4);
        proof.source = SourceId::from_u64(2);
        proof.election_epoch = 2;
        let TriggerStatus::Terminal(receipt) = trigger.poll(&proof) else { panic!("must trigger") };
        assert_eq!(receipt.outcome, TriggerOutcome::Triggered);
        assert_eq!(receipt.decided_at, proof);
        assert_eq!(receipt.lower_bound_ns, 1_600);
        assert!(receipt.verify());
    }

    #[test]
    fn deadline_without_proof_is_overdue() {
        let mut trigger = CalibrationTrigger::new(spec());
        // The error range is so wide that the lower bound never reaches the
        // target before the corrected clock arrives at the deadline.
        assert_eq!(trigger.poll(&evidence(99_999, 100_000, 1)), TriggerStatus::Pending);
        let TriggerStatus::Terminal(receipt) = trigger.poll(&evidence(100_000, 100_000, 2)) else {
            panic!("must expire at the deadline")
        };
        assert_eq!(receipt.outcome, TriggerOutcome::Overdue);
        assert!(receipt.lower_bound_ns < receipt.spec.target_ns);
        assert!(receipt.verify());
    }

    #[test]
    fn proof_beats_a_coincident_deadline() {
        let mut trigger = CalibrationTrigger::new(spec());
        // corrected == deadline and lower == target in the same reading.
        let TriggerStatus::Terminal(receipt) = trigger.poll(&evidence(100_000, 99_000, 1)) else {
            panic!("must terminalize")
        };
        assert_eq!(receipt.outcome, TriggerOutcome::Triggered);
        assert!(receipt.verify());
    }

    #[test]
    fn terminal_state_is_produced_exactly_once() {
        let mut trigger = CalibrationTrigger::new(spec());
        let TriggerStatus::Terminal(first) = trigger.poll(&evidence(2_000, 500, 7)) else {
            panic!("must trigger")
        };
        // Later evidence — even evidence that would decide differently — must
        // not move the latched terminal state.
        assert_eq!(trigger.poll(&evidence(10, u64::MAX, 8)), TriggerStatus::Terminal(first.clone()));
        assert_eq!(trigger.poll(&evidence(100_000, 1, 9)), TriggerStatus::Terminal(first.clone()));
        assert_eq!(trigger.status(), TriggerStatus::Terminal(first.clone()));
        assert_eq!(trigger.receipt(), Some(&first));
    }

    #[test]
    fn restore_preserves_the_original_evidence() {
        let mut trigger = CalibrationTrigger::new(spec());
        let TriggerStatus::Terminal(receipt) = trigger.poll(&evidence(2_000, 500, 7)) else {
            panic!("must trigger")
        };
        let mut restored = CalibrationTrigger::restore(receipt.clone()).unwrap();
        assert_eq!(restored.spec(), spec());
        assert_eq!(restored.poll(&evidence(50_000, 1, 99)), TriggerStatus::Terminal(receipt));
    }

    #[test]
    fn restore_rejects_a_receipt_whose_evidence_lies() {
        let mut trigger = CalibrationTrigger::new(spec());
        let TriggerStatus::Terminal(mut receipt) = trigger.poll(&evidence(2_000, 500, 7)) else {
            panic!("must trigger")
        };
        // A "triggered" receipt whose stored evidence never proved arrival.
        receipt.decided_at.error_bound_ns = 1_500;
        assert!(!receipt.verify());
        assert!(CalibrationTrigger::restore(receipt).is_err());
    }
}
