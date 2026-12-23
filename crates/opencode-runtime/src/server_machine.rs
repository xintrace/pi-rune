//! The Add server and Edit server form state machine: an address and password, and an optional
//! name, checked against the server before it's saved. `Submitting` carries the attempt its
//! results must match; `Closed` keeps the draft so the dialog shows its values as it goes, and
//! ignores every later event, so the form closes at most once.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

pub use rune::SecretString;

use crate::server_url;

/// A backstop for a check that never answers (two 30 s health checks).
pub const CONNECT_TIMEOUT_MS: u64 = 75_000;

/// Process-scoped monotonic counter for submission attempts so a late async result from a closed
/// dialog can never collide with a submission started after reopening.
static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

fn next_attempt() -> u64 {
    NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed)
}

/// Overwrites every byte (including spare capacity) of `s` with volatile zeros and empties it.
pub fn wipe_string(s: &mut String) {
    drop(SecretString::from(std::mem::take(s)));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Url,
    Name,
}

/// The saved server an edit started from, as it is now.
#[derive(PartialEq, Eq)]
pub struct Original {
    pub url: String,
    pub name: Option<String>,
    pub username: Option<String>,
    pub password: Option<SecretString>,
    pub unauthorized: bool,
}

impl fmt::Debug for Original {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Original")
            .field("url", &opencode_kit::servers::redact_url_userinfo(&self.url))
            .field("name", &self.name)
            .field("username", &self.username.as_ref().map(|_| "[REDACTED]"))
            .field("password", &self.password)
            .finish()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Add,
    Edit(Original),
}

/// Non-secret form fields; the password stays solely in the host's non-`Clone` `SecretInput` until submit.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub url: String,
    pub name: String,
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("url", &opencode_kit::servers::redact_url_userinfo(&self.url))
            .field("name", &self.name)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    AddressInvalid,
    /// Already worded: why the connection could not be checked.
    Detail(String),
    /// The server answered HTTP 401 for the supplied credentials.
    Unauthorized,
    ConnectionFailed,
}

/// Where a server lives.
#[derive(PartialEq, Eq)]
pub struct Http {
    pub url: String,
    pub username: Option<String>,
    pub password: Option<SecretString>,
}

impl fmt::Debug for Http {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Http")
            .field("url", &opencode_kit::servers::redact_url_userinfo(&self.url))
            .field("username", &self.username.as_ref().map(|_| "[REDACTED]"))
            .field("password", &self.password)
            .finish()
    }
}

/// A saved server.
#[derive(Debug, PartialEq, Eq)]
pub struct Saved {
    pub http: Http,
    pub name: Option<String>,
}

#[derive(PartialEq, Eq)]
pub enum Save {
    Add(Saved),
    /// The edit moved the server to another address.
    Replace { original: String, server: Saved },
}

impl fmt::Debug for Save {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Add(server) => f.debug_tuple("Add").field(server).finish(),
            Self::Replace { original, server } => f.debug_struct("Replace")
                .field("original", &opencode_kit::servers::redact_url_userinfo(original))
                .field("server", server).finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Editing { error: Option<Error> },
    Submitting { attempt: u64 },
    Closed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct State {
    /// Most recent submission attempt started by this form (`0` before its first submit); issued
    /// attempts come from a process-wide monotonic counter starting at `1`.
    pub attempt: u64,
    pub target: Target,
    pub draft: Draft,
    pub status: Status,
}

pub enum Event {
    FieldChanged(Field, String),
    /// The host's secure password field was edited; clears any error without cloning the secret.
    PasswordChanged,
    SubmitSucceeded { attempt: u64, http: Http },
    SubmitFailed { attempt: u64, error: Error },
    SubmitTimedOut { attempt: u64 },
    /// The edited server as the list has it now; None once it's removed.
    OriginalSynced(Option<Original>),
    Disposed,
}

#[derive(PartialEq, Eq)]
pub enum Effect {
    ConnectHttp { attempt: u64, http: Http },
    TimerStart { attempt: u64 },
    TimerStop,
    Save(Save),
    Close { saved: bool },
}

impl fmt::Debug for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectHttp { attempt, http } => f.debug_struct("ConnectHttp").field("attempt", attempt).field("http", http).finish(),
            Self::TimerStart { attempt } => f.debug_struct("TimerStart").field("attempt", attempt).finish(),
            Self::TimerStop => f.write_str("TimerStop"),
            Self::Save(save) => f.debug_tuple("Save").field(save).finish(),
            Self::Close { saved } => f.debug_struct("Close").field("saved", saved).finish(),
        }
    }
}

impl State {
    pub fn new(target: Target) -> State {
        let draft = match &target {
            Target::Add => Draft::default(),
            Target::Edit(o) => Draft {
                url: o.url.clone(),
                name: o.name.clone().unwrap_or_default(),
            },
        };
        State { attempt: 0, target, draft, status: Status::Editing { error: None } }
    }

    fn error(&self) -> Option<&Error> {
        match &self.status {
            Status::Editing { error } => error.as_ref(),
            _ => None,
        }
    }

    fn close(&mut self) {
        if let Target::Edit(o) = &mut self.target {
            o.username = None;
            o.password = None;
        }
        self.status = Status::Closed;
    }

    pub fn step(&mut self, event: Event) -> Vec<Effect> {
        if self.status == Status::Closed {
            return Vec::new();
        }
        match event {
            Event::Disposed => {
                let submitting = matches!(self.status, Status::Submitting { .. });
                self.close();
                if submitting { vec![Effect::TimerStop] } else { Vec::new() }
            }
            Event::OriginalSynced(original) => self.synced(original),
            Event::SubmitSucceeded { attempt, http } if self.status == (Status::Submitting { attempt }) => self.saved(http),
            Event::SubmitFailed { attempt, error } if self.status == (Status::Submitting { attempt }) => {
                self.status = Status::Editing { error: Some(error) };
                vec![Effect::TimerStop]
            }
            Event::SubmitTimedOut { attempt } if self.status == (Status::Submitting { attempt }) => {
                self.status = Status::Editing { error: Some(Error::ConnectionFailed) };
                vec![Effect::TimerStop]
            }
            _ if matches!(self.status, Status::Submitting { .. }) => Vec::new(),
            Event::FieldChanged(field, value) => {
                let errored = self.error().is_some();
                let slot = match field {
                    Field::Url => &mut self.draft.url,
                    Field::Name => &mut self.draft.name,
                };
                if *slot != value || errored {
                    *slot = value;
                    self.status = Status::Editing { error: None };
                }
                Vec::new()
            }
            Event::PasswordChanged => {
                if self.error().is_some() {
                    self.status = Status::Editing { error: None };
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Where the form points. Reads `password` by borrow (from `SecretInput::expose_secret`) and
    /// allocates a non-`Clone`, capacity-zeroizing `SecretString` only when starting an HTTP check.
    pub fn submit(&mut self, password: &str) -> Vec<Effect> {
        if self.status == Status::Closed || matches!(self.status, Status::Submitting { .. }) {
            return Vec::new();
        }
        let value = self.draft.url.clone();
        let Some(url) = server_url::server_address(&value) else {
            self.status = Status::Editing { error: Some(Error::AddressInvalid) };
            return Vec::new();
        };
        let password = (!password.is_empty()).then_some(password);
        let name = Some(self.draft.name.trim().to_owned()).filter(|n| !n.is_empty());
        // Nothing changed: close, unless the server rejects these credentials, so saving checks them.
        if let Target::Edit(o) = &self.target
            && !o.unauthorized
            && url == o.url
            && name == o.name
            && match (password, o.password.as_ref()) {
                (None, None) => true,
                (Some(pw), Some(orig)) => orig.ct_eq_str(pw),
                _ => false,
            }
        {
            self.close();
            return vec![Effect::Close { saved: false }];
        }
        let username = match &self.target {
            Target::Edit(o) if password.is_some() && url == o.url => o.username.clone(),
            _ => None,
        };
        let attempt = next_attempt();
        self.attempt = attempt;
        self.status = Status::Submitting { attempt };
        vec![
            Effect::ConnectHttp { attempt, http: Http { url, username, password: password.map(SecretString::new) } },
            Effect::TimerStart { attempt },
        ]
    }

    fn saved(&mut self, http: Http) -> Vec<Effect> {
        let name = Some(self.draft.name.trim().to_owned()).filter(|n| !n.is_empty());
        let server = Saved { http, name };
        let save = match &self.target {
            Target::Edit(o) if o.url != server.http.url => Save::Replace { original: o.url.clone(), server },
            _ => Save::Add(server),
        };
        self.close();
        vec![Effect::TimerStop, Effect::Save(save), Effect::Close { saved: true }]
    }

    fn synced(&mut self, original: Option<Original>) -> Vec<Effect> {
        let Target::Edit(current) = &self.target else { return Vec::new() };
        // The edited server was removed elsewhere: there is nothing left to save to.
        let Some(original) = original else {
            let submitting = matches!(self.status, Status::Submitting { .. });
            self.close();
            let mut out = if submitting { vec![Effect::TimerStop] } else { Vec::new() };
            out.push(Effect::Close { saved: false });
            return out;
        };
        if *current != original {
            self.target = Target::Edit(original);
        }
        Vec::new()
    }
}

/// What the dialog shows (`selectServerConnectView`).
pub struct View {
    pub busy: bool,
    pub disabled: bool,
    pub signed_out: bool,
    pub error: Option<Error>,
}

pub fn view(s: &State) -> View {
    View {
        busy: matches!(s.status, Status::Submitting { .. }),
        disabled: !matches!(s.status, Status::Editing { .. }),
        signed_out: matches!(&s.target, Target::Edit(o) if o.unauthorized),
        error: s.error().cloned(),
    }
}
