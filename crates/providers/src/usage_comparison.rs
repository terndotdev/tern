//! Read-only usage comparison for the accounts and instances the app already knows.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use serde_json::{Map, Value};
use tern_protocol::server::{AuthStatus, ProviderStatus, ServerProvider};
use tern_protocol::usage_limits::{UnavailableReason, UsageLimits, UsageWindow};

use crate::claude_accounts::Account;
use crate::provider_settings::{self, Service};
use crate::{accounts, usage_limits};

/// The limits as reported by the server, before the summary clears expired windows.
pub type Reports = HashMap<String, UsageLimits>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Reported,
    Disabled,
    SignedOut,
    NeedsAccess,
    Unsupported,
    Unavailable,
    Missing,
}

#[derive(Debug, Clone)]
pub struct Source {
    pub service: Service,
    /// The agent instance on the server it is read through, if any.
    pub instance_id: Option<String>,
    pub name: String,
    pub email: Option<String>,
    /// Its plan as its sign-in names it, such as `default_claude_max_5x`
    /// or "ChatGPT Pro 200 Subscription".
    pub plan: Option<String>,
    pub active: bool,
    pub availability: Availability,
    pub reading: Option<Reading>,
}

#[derive(Debug, Clone)]
pub struct Reading {
    pub checked_at: String,
    pub cached: bool,
    pub windows: Vec<UsageWindow>,
}

impl Reading {
    pub fn is_cached(&self, now: Timestamp) -> bool {
        self.cached
            || self.checked_at.parse::<Timestamp>().ok().is_none_or(|at| {
                now < at
                    || now.duration_since(at).as_secs()
                        >= usage_limits::AUTO_REFRESH_INTERVAL.as_secs() as i64
            })
    }
}

pub struct Claude<'a> {
    pub accounts: &'a [Account],
    pub active: Option<&'a str>,
    /// The instance that shares the local CLI sign-in, if it can be attributed to
    /// the currently saved account.
    pub shared: Option<&'a ServerProvider>,
}

pub fn sources(
    providers: &[ServerProvider],
    saved: &Map<String, Value>,
    reports: &Reports,
    connected: bool,
    claude: Claude<'_>,
) -> Vec<Source> {
    let mut sources = Vec::new();
    let mut represented = HashSet::new();
    for account in claude.accounts {
        let active = claude.active == Some(account.id.as_str());
        let shared = claude.shared.filter(|_| active);
        if let Some(shared) = shared {
            represented.insert(shared.instance_id.clone());
        }
        let report = shared.and_then(|provider| reports.get(&provider.instance_id));
        let availability = availability(shared, report);
        let reported = reading(report, !connected || availability != Availability::Reported);
        let prior = account.comparison_limits.as_ref().map(|saved| Reading {
            checked_at: saved.oldest_read().to_owned(),
            cached: true,
            windows: saved.windows.clone(),
        });
        let reading = [reported, prior]
            .into_iter()
            .flatten()
            .max_by_key(|reading| {
                (
                    reading.checked_at.parse::<Timestamp>().ok(),
                    !reading.cached,
                )
            })
            .or_else(|| {
                let limits = account
                    .limits
                    .as_ref()
                    .filter(|limits| !limits.windows.is_empty())?;
                Some(Reading {
                    checked_at: limits.oldest_read().to_owned(),
                    cached: true,
                    windows: limits
                        .windows
                        .iter()
                        .map(|window| window.window())
                        .collect(),
                })
            });
        sources.push(Source {
            service: Service::Claude,
            instance_id: shared.map(|provider| provider.instance_id.clone()),
            name: account.name().to_owned(),
            email: account.email.clone(),
            plan: account
                .plan
                .clone()
                .or_else(|| shared.and_then(|p| p.auth.as_ref()?.label.clone())),
            active,
            availability: if shared.is_none() && reading.is_some() {
                Availability::Reported
            } else {
                availability
            },
            reading,
        });
    }
    for service in Service::ALL {
        let instances = accounts::instances(service, providers, saved);
        let mut ids: Vec<_> = instances
            .into_iter()
            .map(|instance| instance.id)
            .filter(|id| {
                saved.contains_key(id) || provider_settings::provider(providers, id).is_some()
            })
            .collect();
        let mut extra: Vec<_> = providers
            .iter()
            .filter(|provider| provider.driver.as_deref() == Some(service.driver()))
            .filter(|provider| {
                service != Service::Google
                    || provider.enabled
                    || saved.contains_key(&provider.instance_id)
            })
            .map(|provider| provider.instance_id.clone())
            .chain(
                saved
                    .iter()
                    .filter(|(_, value)| {
                        service == Service::Google
                            && provider_settings::is_antigravity_agent(Some(value))
                    })
                    .map(|(id, _)| id.clone()),
            )
            .filter(|id| !ids.contains(id))
            .collect();
        extra.sort();
        ids.extend(extra);
        for id in ids.into_iter().filter(|id| represented.insert(id.clone())) {
            let provider = provider_settings::provider(providers, &id);
            let report = reports.get(&id);
            let mut availability = availability(provider, report);
            if provider.is_none()
                && saved
                    .get(&id)
                    .is_some_and(|value| value["enabled"] == false)
            {
                availability = Availability::Disabled;
            }
            sources.push(Source {
                service,
                instance_id: Some(id.clone()),
                name: accounts::name(saved.get(&id), provider).unwrap_or(id),
                email: provider.and_then(|p| p.auth.as_ref()?.email.clone()),
                plan: provider.and_then(|p| p.auth.as_ref()?.label.clone()),
                active: false,
                availability,
                reading: reading(report, !connected || availability != Availability::Reported),
            });
        }
    }
    sources
}

fn reading(limits: Option<&UsageLimits>, cached: bool) -> Option<Reading> {
    let limits = limits.filter(|limits| !limits.windows.is_empty())?;
    Some(Reading {
        checked_at: limits.checked_at.clone(),
        cached,
        windows: limits.windows.clone(),
    })
}

fn availability(provider: Option<&ServerProvider>, report: Option<&UsageLimits>) -> Availability {
    if let Some(provider) = provider {
        if !provider.enabled || provider.status == ProviderStatus::Disabled {
            return Availability::Disabled;
        }
        if provider
            .auth
            .as_ref()
            .is_some_and(|auth| auth.status == AuthStatus::Unauthenticated)
        {
            return Availability::SignedOut;
        }
        if !provider.installed || provider.availability.as_deref() == Some("unavailable") {
            return Availability::Unavailable;
        }
    }
    if let Some(report) = report {
        if report.needs_usage_access == Some(true) {
            return Availability::NeedsAccess;
        }
        if let Some(unavailable) = &report.unavailable {
            return if unavailable.reason == UnavailableReason::Unsupported {
                Availability::Unsupported
            } else {
                Availability::Unavailable
            };
        }
        if !report.windows.is_empty() {
            return Availability::Reported;
        }
    }
    Availability::Missing
}

#[cfg(test)]
mod tests;
