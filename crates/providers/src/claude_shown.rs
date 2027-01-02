//! What the settings, the thread panel and the thread show of the Claude accounts.

use std::collections::HashSet;

use jiff::Timestamp;
use tern_protocol::ids::RunId;

use crate::claude_accounts::{self as logic, Account, AccountError, Accounts, Offer, ShownName};
use crate::claude_add::{Choice, Phase};
use crate::claude_switch as switching;
use crate::claude_usage::Checks;

/// The accounts and what goes on with them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShownAccounts {
    pub accounts: Vec<Account>,
    /// The local store has yet to return its first list.
    pub loading: bool,
    /// The account Claude runs with: the one the folder in use is signed
    /// in to.
    pub signed_in: Option<String>,
    /// The account Claude runs with, by its id, while the server finds it
    /// signed out. Its folder can go on naming it, so `signed_in` may too.
    pub signed_out: Option<String>,
    /// Whether the active server runs on this Mac.
    pub local: bool,
    pub busy: bool,
    pub error: Option<AccountError>,
    /// The active server's Claude runs a usage limit stopped, whose notices
    /// offer a switch.
    pub limited_runs: HashSet<RunId>,
    /// Going back up the order, waiting for Claude turns to end: the
    /// account it goes back to, and when it switches anyway.
    pub waiting: Option<(ShownName, Timestamp)>,
    /// Every account is at its limit, with when tern carries on if an
    /// account says when it resets.
    pub all_limited: Option<Option<Timestamp>>,
    /// The account the user switched to while Claude turns ran, until they
    /// end.
    pub running_notice: Option<ShownName>,
    /// Checking the limits of the accounts not in use, and why a check
    /// failed.
    pub checks: Checks,
}

impl ShownAccounts {
    /// What to offer about a Claude limit on the active server.
    pub fn offer(&self) -> Offer {
        let accounts = Accounts {
            accounts: self.accounts.clone(),
            ..Accounts::default()
        };
        logic::offer(self.local, &accounts, self.signed_in.as_deref())
    }

    /// The accounts Claude can switch to other than the one in use, the
    /// first with room before the rest, which are in the user's order.
    pub fn others(&self) -> Vec<&Account> {
        switching::others(&self.accounts, self.signed_in.as_deref(), Timestamp::now())
    }
}

/// What the user asks of the accounts.
pub enum AccountAsk {
    /// To read the limits of those not in use.
    Check,
    /// To have Claude run with this one.
    Switch(String),
    Add,
    /// To sign in again where this Claude instance runs, with no new folder.
    SignInHere {
        instance: String,
    },
    /// To sign in to one that is signed out, which keeps its place.
    SignInAgain(String),
    CancelAdding,
    FinishAdding(Choice),
    /// To move one to this gap in the order.
    Move {
        account: String,
        slot: usize,
    },
    Rename {
        account: String,
        label: String,
    },
    /// To forget one.
    Remove(String),
}

/// How far adding an account is.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownAdding {
    pub phase: Phase,
    /// Whether the user signs in where Claude runs, which adds no folder.
    pub here: bool,
    /// The name of the account the user is signing in to again, when they
    /// asked to.
    pub again: Option<ShownName>,
    /// The name of the account Claude runs with.
    pub active: Option<ShownName>,
    /// The name of the account added, once the folder names it.
    pub added: Option<ShownName>,
    /// Whether the finish asks to switch to the account added.
    pub can_switch: bool,
}
