//! A proposal on its way to Upwork. Wire values are frozen: they are stored in the shared SQLite file.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalState {
    /// drafts and preview being built
    Preparing,
    /// preview shown in Discord, waiting for his Confirm
    Preview,
    /// Confirm pressed, the submit call is running
    Submitting,
    Submitted,
    /// the submit call ended without a clear answer (crash, timeout): check Upwork before retrying
    Unknown,
    /// the bot restarted while preparing
    Interrupted,
    Failed,
    Cancelled,
    /// the draft changed or the preview is too old
    Expired,
    /// a newer preview for the same job replaced it
    Superseded,
}

impl ProposalState {
    pub const ALL: [Self; 10] = [
        Self::Preparing,
        Self::Preview,
        Self::Submitting,
        Self::Submitted,
        Self::Unknown,
        Self::Interrupted,
        Self::Failed,
        Self::Cancelled,
        Self::Expired,
        Self::Superseded,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Preview => "preview",
            Self::Submitting => "submitting",
            Self::Submitted => "submitted",
            Self::Unknown => "unknown",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.as_str() == s)
    }

    /// States that block a second operation on the same job.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Preparing | Self::Submitting | Self::Submitted | Self::Unknown)
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        use ProposalState::*;
        matches!(
            (self, next),
            (Preparing, Preview | Failed | Interrupted)
                | (Preview, Submitting | Cancelled | Expired | Superseded)
                | (Submitting, Submitted | Unknown | Failed)
                | (Unknown, Submitted)
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    pub id: String,
    pub job: String,
    pub thread: String,
    /// sha256 of the job block the preview was built from
    pub version: String,
    pub state: ProposalState,
    pub updated: f64,
    pub data: Value,
}

#[cfg(test)]
mod tests {
    use super::ProposalState::*;

    #[test]
    fn only_forward_moves() {
        assert!(Preview.can_transition_to(Submitting));
        assert!(Unknown.can_transition_to(Submitted));
        assert!(!Submitted.can_transition_to(Preview));
        assert!(!Cancelled.can_transition_to(Submitting));
        for s in super::ProposalState::ALL {
            assert_eq!(super::ProposalState::parse(s.as_str()), Some(s));
        }
    }
}
