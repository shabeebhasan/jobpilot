//! What the bot sends and receives on Discord, independent of the transport. Button custom ids
//! are a frozen wire format: buttons posted by the Python bot keep working after the switch.

/// Button colours (Discord's numbers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Primary = 1,
    Secondary = 2,
    Success = 3,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub label: String,
    pub style: Style,
    pub custom_id: String,
    pub disabled: bool,
}

impl Button {
    pub fn new(label: &str, style: Style, action: &Action) -> Self {
        Self {
            label: label.into(),
            style,
            custom_id: action.custom_id(),
            disabled: false,
        }
    }
}

/// One outgoing message. Mentions never ping (model text could contain @everyone).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    pub content: String,
    pub buttons: Vec<Button>,
    /// (file name, bytes)
    pub file: Option<(String, Vec<u8>)>,
}

impl Out {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            ..Default::default()
        }
    }

    pub fn with_buttons(content: impl Into<String>, buttons: Vec<Button>) -> Self {
        Self {
            content: content.into(),
            buttons,
            file: None,
        }
    }

    pub fn with_file(content: impl Into<String>, name: &str, bytes: Vec<u8>) -> Self {
        Self {
            content: content.into(),
            buttons: Vec::new(),
            file: Some((name.into(), bytes)),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attachment {
    pub url: String,
    pub filename: String,
    pub content_type: String,
}

/// A message someone wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Incoming {
    pub id: u64,
    pub channel_id: u64,
    pub author_id: u64,
    pub author_bot: bool,
    pub content: String,
    pub attachments: Vec<Attachment>,
}

/// A button press.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Press {
    pub id: u64,
    pub token: String,
    pub channel_id: u64,
    pub user_id: u64,
    pub custom_id: String,
}

/// The first answer to a press (Discord wants one within three seconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PressReply {
    /// acknowledge; the work's messages follow in the channel
    Defer,
    Message {
        content: String,
        ephemeral: bool,
    },
    /// redraw the pressed message's buttons (a decision greys them out)
    Buttons(Vec<Button>),
}

/// What a button does, parsed from its custom id `kind|arg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// write a proposal for the job thread (`wrt|thread`)
    Write(String),
    /// build a preview of draft A/B (`snd|A`)
    Send(String),
    /// submit a pending Claude preview (`cfm|key`)
    Confirm(String),
    Cancel(String),
    /// Codex flow: submit / cancel / check a stored preview (`pcf|`, `pcn|`, `pst|`)
    ProposalConfirm(String),
    ProposalCancel(String),
    ProposalStatus(String),
    /// open a job's form on this Mac and stop before Submit (`aff|`)
    FormFill(String),
    /// founders.py cold emails (`fsd|`, `fsk|`)
    FounderSend(String),
    FounderSkip(String),
    /// sitepitch local-business emails (`csd|`, `csk|`)
    SiteSend(String),
    SiteSkip(String),
    /// applymail drafts (`aml|`, `amc|`)
    MailSend(String),
    MailCancel(String),
    /// one answer to an approval question (`dcv|id|1`); lives only while the bot runs
    Decision(String, bool),
    Unknown(String),
}

impl Action {
    pub fn parse(custom_id: &str) -> Self {
        let (kind, arg) = custom_id.split_once('|').unwrap_or((custom_id, ""));
        let a = arg.to_string();
        match kind {
            "wrt" => Self::Write(a),
            "snd" => Self::Send(a),
            "cfm" => Self::Confirm(a),
            "can" => Self::Cancel(a),
            "pcf" => Self::ProposalConfirm(a),
            "pcn" => Self::ProposalCancel(a),
            "pst" => Self::ProposalStatus(a),
            "aff" => Self::FormFill(a),
            "fsd" => Self::FounderSend(a),
            "fsk" => Self::FounderSkip(a),
            "csd" => Self::SiteSend(a),
            "csk" => Self::SiteSkip(a),
            "aml" => Self::MailSend(a),
            "amc" => Self::MailCancel(a),
            "dcv" => match arg.rsplit_once('|') {
                Some((id, yes)) => Self::Decision(id.into(), yes == "1"),
                None => Self::Unknown(custom_id.into()),
            },
            _ => Self::Unknown(custom_id.into()),
        }
    }

    pub fn custom_id(&self) -> String {
        let (kind, arg) = match self {
            Self::Write(a) => ("wrt", a),
            Self::Send(a) => ("snd", a),
            Self::Confirm(a) => ("cfm", a),
            Self::Cancel(a) => ("can", a),
            Self::ProposalConfirm(a) => ("pcf", a),
            Self::ProposalCancel(a) => ("pcn", a),
            Self::ProposalStatus(a) => ("pst", a),
            Self::FormFill(a) => ("aff", a),
            Self::FounderSend(a) => ("fsd", a),
            Self::FounderSkip(a) => ("fsk", a),
            Self::SiteSend(a) => ("csd", a),
            Self::SiteSkip(a) => ("csk", a),
            Self::MailSend(a) => ("aml", a),
            Self::MailCancel(a) => ("amc", a),
            Self::Decision(id, yes) => return format!("dcv|{id}|{}", if *yes { 1 } else { 0 }),
            Self::Unknown(raw) => return raw.clone(),
        };
        format!("{kind}|{arg}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_ids_round_trip() {
        for id in [
            "wrt|123",
            "snd|A",
            "cfm|1700000000000",
            "can|1",
            "pcf|abc",
            "pcn|abc",
            "pst|abc",
            "aff|x",
            "fsd|f1",
            "fsk|f1",
            "csd|c1",
            "csk|c1",
            "aml|d",
            "amc|d",
            "dcv|k|1",
            "dcv|k|0",
        ] {
            assert_eq!(Action::parse(id).custom_id(), id);
        }
        assert_eq!(Action::parse("snd|B"), Action::Send("B".into()));
        assert!(matches!(Action::parse("0f3a9c"), Action::Unknown(_)));
    }
}
