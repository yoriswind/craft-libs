//! Decision for explicitly opening a saved session in a chosen editor.
//!
//! The caller verifies the executable with its existing update or install
//! policy, and prepares the app's payloads in isolation. This module binds
//! the reported outcome to the selected executable and checkpoint. It does
//! not open a document, launch an editor, or transfer ownership.

/// Exact subject of the editor's restore report and the user's choice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    /// Digest of the verified selected executable.
    pub editor_digest: [u8; 32],
    /// Digest of the immutable checkpoint examined by that executable.
    pub checkpoint_digest: [u8; 32],
    /// The live source revision captured for this request.
    pub source_revision: u64,
}

/// What the selected editor could prepare from the checkpoint.
pub enum Preparation<Full, Copy> {
    /// The app verified the snapshot, history, and saved cursor.
    Full(Full),
    /// Only the snapshot is readable. The copy must stay separate.
    SnapshotOnly {
        /// Prepared snapshot copy with no original path or history attached.
        copy: Copy,
        /// App-provided reason the full session could not be restored.
        reason: String,
    },
    /// The selected editor could not prepare even a snapshot.
    Unavailable {
        /// App-provided reason the selected editor cannot open the session.
        reason: String,
    },
}

/// Which operation the editor may offer to the user.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability<'a> {
    /// The selected editor can restore the full session.
    Full,
    /// The selected editor can open an independent copy with no saved history.
    SnapshotOnly(&'a str),
    /// Continue working in the original editor.
    Stay(&'a str),
}

/// Human choice recorded by the app after showing the offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    /// Restore the full session in the selected editor.
    Restore,
    /// Open the readable snapshot as a separate unsaved copy.
    CopySnapshot,
    /// Keep the original editor and session.
    Stay,
}

/// Reason for leaving the source session as-is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StayReason {
    /// The user selected the existing editor.
    Declined,
    /// The target, checkpoint or live source revision no longer matches.
    Changed,
    /// The user did not authorize the kind of restore the target can provide.
    IncompatibleChoice,
}

/// A checked resolution that the host can apply through its normal editor APIs.
#[derive(Debug, Eq, PartialEq)]
pub enum Resolution<Full, Copy> {
    /// Adopt the full prepared session after the normal ownership handoff.
    Restore(Full),
    /// Open the prepared snapshot without transferring ownership from the source.
    OpenCopy(Copy),
    /// Leave the existing session active and editable.
    Stay(StayReason),
}

/// Prepared session kept in isolation while the user considers the offer.
pub struct Offer<Full, Copy> {
    binding: Binding,
    prepared: Preparation<Full, Copy>,
}

impl<Full, Copy> Offer<Full, Copy> {
    /// Associate a preparation with the exact checkpoint and verified editor.
    pub fn new(binding: Binding, prepared: Preparation<Full, Copy>) -> Self {
        Self { binding, prepared }
    }

    /// Report the available operation without using or changing the source session.
    pub fn capability(&self) -> Capability<'_> {
        match &self.prepared {
            Preparation::Full(_) => Capability::Full,
            Preparation::SnapshotOnly { reason, .. } => Capability::SnapshotOnly(reason),
            Preparation::Unavailable { reason } => Capability::Stay(reason),
        }
    }

    /// Consume the prepared value after a human choice. The host must recheck
    /// the selected artifact, checkpoint, and live source revision and supply
    /// that current binding before it acts. A changed binding never authorizes
    /// an open. Approval for a full restore does not authorize snapshot fallback.
    pub fn resolve(self, choice: Choice, current: Binding) -> Resolution<Full, Copy> {
        if choice == Choice::Stay {
            return Resolution::Stay(StayReason::Declined);
        }
        if current != self.binding {
            return Resolution::Stay(StayReason::Changed);
        }
        match (choice, self.prepared) {
            (Choice::Restore, Preparation::Full(value)) => Resolution::Restore(value),
            (Choice::CopySnapshot, Preparation::SnapshotOnly { copy, .. }) => Resolution::OpenCopy(copy),
            _ => Resolution::Stay(StayReason::IncompatibleChoice),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BINDING: Binding = Binding { editor_digest: [1; 32], checkpoint_digest: [2; 32], source_revision: 7 };

    fn snapshot_offer() -> Offer<&'static str, &'static str> {
        Offer::new(BINDING, Preparation::SnapshotOnly { copy: "snapshot", reason: "unsupported history".into() })
    }

    #[test]
    fn snapshot_copy_needs_its_own_consent() {
        let offer = snapshot_offer();
        assert_eq!(offer.capability(), Capability::SnapshotOnly("unsupported history"));
        assert_eq!(offer.resolve(Choice::Restore, BINDING), Resolution::Stay(StayReason::IncompatibleChoice));
        assert_eq!(snapshot_offer().resolve(Choice::CopySnapshot, BINDING), Resolution::OpenCopy("snapshot"));
        assert_eq!(snapshot_offer().resolve(Choice::Stay, BINDING), Resolution::Stay(StayReason::Declined));
    }

    #[test]
    fn a_full_restore_requires_the_same_target_checkpoint_and_source_revision() {
        let full = || Offer::<_, ()>::new(BINDING, Preparation::Full("session"));
        assert_eq!(full().resolve(Choice::Restore, BINDING), Resolution::Restore("session"));
        for changed in [
            Binding { editor_digest: [3; 32], ..BINDING },
            Binding { checkpoint_digest: [4; 32], ..BINDING },
            Binding { source_revision: 8, ..BINDING },
        ] {
            assert_eq!(full().resolve(Choice::Restore, changed), Resolution::Stay(StayReason::Changed));
            assert_eq!(snapshot_offer().resolve(Choice::CopySnapshot, changed), Resolution::Stay(StayReason::Changed));
        }
    }

    #[test]
    fn an_unreadable_snapshot_never_opens() {
        let unavailable = || Offer::<(), ()>::new(BINDING, Preparation::Unavailable { reason: "unsupported snapshot".into() });
        assert_eq!(unavailable().capability(), Capability::Stay("unsupported snapshot"));
        for choice in [Choice::Restore, Choice::CopySnapshot] {
            assert_eq!(unavailable().resolve(choice, BINDING), Resolution::Stay(StayReason::IncompatibleChoice));
        }
    }
}
