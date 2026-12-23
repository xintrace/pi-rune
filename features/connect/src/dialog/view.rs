//! What the dialog shows for its step: the frame around it and the body inside.

use super::{AccountAction, ClaudePhase, Dialog, Step, claude_checking};
use crate::machine::{self as conn, Screen, State as Conn};

/// Which frame the step uses: the searchable list, the models, the accounts, or a provider step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Picker,
    Models,
    Accounts,
    Provider,
}

pub fn frame(d: &Dialog) -> Frame {
    match d.provider.as_ref().map(|p| &p.step) {
        None => Frame::Picker,
        Some(Step::Models) => Frame::Models,
        Some(Step::Accounts { .. }) => Frame::Accounts,
        Some(_) => Frame::Provider,
    }
}

/// What a provider step's body shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Picker,
    Models,
    Accounts { can_add: bool, identity: Option<String> },
    Claude { checking: bool, can_check: bool, timed_out: bool },
    Screen(Screen),
}

pub fn body(d: &Dialog) -> Body {
    let Some(p) = &d.provider else { return Body::Picker };
    match &p.step {
        Step::Models => Body::Models,
        Step::Accounts { action, connect } => {
            let busy = matches!(action, AccountAction::Activating { .. } | AccountAction::Removing { .. });
            let identity = p.accounts.identity.as_deref().filter(|id| !id.is_empty()).map(str::to_owned);
            let can_add = !busy && identity.is_none() && conn::catalog(connect).is_some_and(|c| !c.methods.is_empty());
            Body::Accounts { can_add, identity }
        }
        _ if matches!(p.step.connect(), Some(Conn::Failed(..))) => Body::Screen(Screen::Failed),
        Step::Claude { phase, connect, .. } => Body::Claude {
            checking: claude_checking(phase, connect),
            can_check: !matches!(connect, Conn::Loading { .. }),
            timed_out: matches!(phase, ClaudePhase::TimedOut { .. }),
        },
        Step::Connect { connect, .. } => Body::Screen(conn::screen(connect)),
    }
}
