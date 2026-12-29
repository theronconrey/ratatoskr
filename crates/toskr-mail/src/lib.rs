//! Ratatoskr's mail agent.
//!
//! It tells participants by email about changes to their waves. Three
//! things happen, in three places that do not wait on each other:
//!
//! 1. [`notify`] looks at the store and decides who is due a mail now, by
//!    the rules in [`notices`]: immediately, hourly or daily as each
//!    account chose; never about their own changes, a wave they have open,
//!    or something they have already been told. For each it writes a
//!    message, signs it with DKIM, puts it in the store's queue and records
//!    what the participant has now been told.
//! 2. Whoever runs the agent takes messages that are due from the queue
//!    with [`mail_to_send`], which holds back what is over one recipient's
//!    daily limit, and hands each to a [`Transport`], such as an [`SmtpRelay`].
//! 3. [`record_outcome`] writes down what happened: sent, to be tried
//!    again later, or given up.
//!
//! Only the first and the last touch the store, and neither waits on the
//! network, so both can run on the thread that owns the store while the
//! sending happens elsewhere.

mod dkim;
mod message;
mod notices;
mod send;

pub use dkim::{DkimError, DkimKey};
pub use message::{MailConfig, compose};
pub use notices::{BlipNotice, Notice, Timing, WaveNotice, due_notices, notify};
pub use send::{
    MAX_ATTEMPTS, Outcome, Relay, RelaySecurity, SendError, SmtpRelay, Transport, mail_to_send,
    record_outcome, retry_delay,
};

use std::fmt;

/// Why the agent could not do something.
#[derive(Debug)]
pub enum MailError {
    /// The wave model or the store failed.
    Wave(toskr_wave::WaveError),
    /// A message could not be signed.
    Dkim(DkimError),
    /// A message could not be written.
    Compose(String),
}

impl fmt::Display for MailError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wave(err) => write!(f, "{err}"),
            Self::Dkim(err) => write!(f, "{err}"),
            Self::Compose(reason) => write!(f, "the message could not be written: {reason}"),
        }
    }
}

impl std::error::Error for MailError {}

impl From<toskr_wave::WaveError> for MailError {
    fn from(err: toskr_wave::WaveError) -> Self {
        Self::Wave(err)
    }
}

impl From<toskr_store::StoreError> for MailError {
    fn from(err: toskr_store::StoreError) -> Self {
        Self::Wave(err.into())
    }
}

impl From<DkimError> for MailError {
    fn from(err: DkimError) -> Self {
        Self::Dkim(err)
    }
}
