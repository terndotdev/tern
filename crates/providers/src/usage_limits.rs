//! Provider usage limits as the thread panel shows them: which providers get
//! an item, in what order their windows go, which one an item shows, how near
//! its limit it is, and the times beside them.
//!
//! The rules follow `upstream/packages/shared/src/usageLimits.ts` and
//! `usageLimitsCopy.ts`, in English and Korean. The window an item shows and
//! the colors follow Orca's usage display.

use std::time::{Duration, Instant};

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use tern_protocol::server::{AuthStatus, ServerProvider};
use tern_protocol::usage_limits::{UnavailableReason, UsageLimits, UsageWindow, WindowKind};

use tern_core::timestamps;
use tern_l10n::Locale;

/// The share of a window used from which it warns, as Orca has it.
pub const WARNING_PERCENT: u8 = 80;
/// The share of a window used from which it is urgent, as Orca has it.
pub const URGENT_PERCENT: u8 = 90;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// A provider the thread panel has an item for.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderLimits<'a> {
    pub instance_id: &'a str,
    pub driver: Option<&'a str>,
    pub name: &'a str,
    pub state: LimitsState<'a>,
    /// The whole report, when the provider sent one.
    pub limits: Option<&'a UsageLimits>,
}

/// What a provider's item says.
#[derive(Debug, Clone, PartialEq)]
pub enum LimitsState<'a> {
    /// The server may not read the provider's sign-in yet.
    NeedsAccess,
    /// The limits could not be read, with the provider's reason if it gave one.
    Unavailable(Option<&'a str>),
    /// The provider reported no windows.
    Empty,
    /// Its windows, in the order they show.
    Windows(Vec<&'a UsageWindow>),
}

/// The providers that can get an item, in the server's order: those that
/// are connected, meaning they can run here and are not signed out, and that
/// have limits to show. An account without limits, such as one on an API key,
/// gets none unless it has a usage page of its own to link to. An instance the
/// server lists twice gets one.
pub fn providers(providers: &[ServerProvider]) -> Vec<ProviderLimits<'_>> {
    let mut seen = Vec::new();
    providers
        .iter()
        .filter(|provider| {
            provider.enabled
                && provider.installed
                && provider.availability.as_deref() != Some("unavailable")
        })
        .filter_map(|provider| {
            let signed_out = provider
                .auth
                .as_ref()
                .is_some_and(|auth| auth.status == AuthStatus::Unauthenticated);
            let limits = provider.usage_limits.as_ref();
            if signed_out {
                return None;
            }
            let state = state(limits?)?;
            Some(ProviderLimits {
                instance_id: &provider.instance_id,
                driver: provider.driver.as_deref(),
                name: provider
                    .display_name
                    .as_deref()
                    .unwrap_or(&provider.instance_id),
                state,
                limits,
            })
        })
        .filter(|item| {
            let first = !seen.contains(&item.instance_id);
            seen.push(item.instance_id);
            first
        })
        .collect()
}

/// What `limits` say, or `None` for an account that has none to show.
fn state(limits: &UsageLimits) -> Option<LimitsState<'_>> {
    if limits.needs_usage_access == Some(true) {
        return Some(LimitsState::NeedsAccess);
    }
    if let Some(unavailable) = &limits.unavailable {
        if unavailable.reason == UnavailableReason::Unsupported && limits.external_usage.is_none() {
            return None;
        }
        // A failed check keeps the last windows it read; those still show.
        if limits.windows.is_empty() || unavailable.reason == UnavailableReason::Unsupported {
            return Some(LimitsState::Unavailable(unavailable.message.as_deref()));
        }
    }
    if limits.windows.is_empty() {
        return Some(LimitsState::Empty);
    }
    Some(LimitsState::Windows(ordered(&limits.windows)))
}

/// `windows` in the order they show: the provider-wide ones first, session,
/// weekly, monthly, then any other, and after them those for some models
/// only, in the same order. Windows alike keep the server's order.
pub fn ordered(windows: &[UsageWindow]) -> Vec<&UsageWindow> {
    let mut ordered: Vec<&UsageWindow> = windows.iter().collect();
    ordered.sort_by_key(|window| (scope(window).is_some(), kind_rank(window.kind)));
    ordered
}

pub(crate) fn kind_rank(kind: WindowKind) -> u8 {
    match kind {
        WindowKind::Session => 0,
        WindowKind::Weekly => 1,
        WindowKind::Monthly => 2,
        WindowKind::Other => 3,
    }
}

/// The models a window is for, when not all of them: the part of its label
/// after " · ", as Claude names its Fable allowance "Weekly · Fable", else the
/// model ids it lists.
pub fn scope(window: &UsageWindow) -> Option<String> {
    if let Some((_, scope)) = window.label.split_once(" · ") {
        return Some(scope.trim().to_owned());
    }
    match &window.model_ids {
        Some(models) if !models.is_empty() => Some(models.join(", ")),
        _ => None,
    }
}

/// The selected provider's session limit. Antigravity's Claude and Gemini
/// models each have their own session window.
pub fn session_window<'a>(
    provider: &ProviderLimits<'a>,
    model: Option<&str>,
) -> Option<&'a UsageWindow> {
    let LimitsState::Windows(windows) = &provider.state else {
        return None;
    };
    let mut sessions = windows
        .iter()
        .copied()
        .filter(|window| window.kind == WindowKind::Session);
    if provider.driver != Some("antigravity") {
        return sessions.next();
    }

    let family = model.and_then(|model| model.split('-').next());
    let scoped = family.and_then(|family| {
        sessions
            .clone()
            .find(|window| scope(window).is_some_and(|scope| scope.eq_ignore_ascii_case(family)))
    });
    scoped.or_else(|| sessions.find(|window| scope(window).is_none()))
}

/// How near its limit a window is, which colors its bar and its share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warning,
    Urgent,
}

/// How near its limit a window used this much is. It goes by the whole
/// percent shown, so the color and the number agree.
pub fn status(used_percent: f64) -> Status {
    match percent(used_percent) {
        used if used >= f64::from(URGENT_PERCENT) => Status::Urgent,
        used if used >= f64::from(WARNING_PERCENT) => Status::Warning,
        _ => Status::Ok,
    }
}

/// The window used most of `windows`; of those used alike, the first.
fn most_used<'a>(windows: impl Iterator<Item = &'a UsageWindow>) -> Option<&'a UsageWindow> {
    windows.fold(None, |most, window| match most {
        Some(most) if percent(most.used_percent) >= percent(window.used_percent) => Some(most),
        _ => Some(window),
    })
}

/// The window a provider's item shows in the bar: the one for all models
/// used most, else, when every window is for some models only, the one used
/// most. Of windows used alike, the first in `windows` wins.
pub fn headline<'a>(windows: &[&'a UsageWindow]) -> Option<&'a UsageWindow> {
    most_used(
        windows
            .iter()
            .copied()
            .filter(|window| scope(window).is_none()),
    )
    .or_else(|| most_used(windows.iter().copied()))
}

/// A window for some models only that is urgent while the [`headline`] is
/// not, which the item names beside it so it is not missed: the one used
/// most.
pub fn scoped_alert<'a>(windows: &[&'a UsageWindow]) -> Option<&'a UsageWindow> {
    let headline = headline(windows)?;
    if status(headline.used_percent) == Status::Urgent {
        return None;
    }
    most_used(windows.iter().copied().filter(|window| {
        !std::ptr::eq(*window, headline)
            && scope(window).is_some()
            && status(window.used_percent) == Status::Urgent
    }))
}

const DEFAULT_PROVIDER_ORDER: [&str; 3] = ["codex", "claudeAgent", "antigravity"];

/// Which providers the user shows in the thread panel and in what order, by
/// instance id. Every connected provider shows unless the user hid it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderChoices {
    shown: Vec<String>,
    hidden: Vec<String>,
    order: Vec<String>,
}

impl ProviderChoices {
    /// The choices kept as these lists. An instance in both is hidden.
    pub fn from_keys<'a>(
        shown: impl IntoIterator<Item = &'a str>,
        hidden: impl IntoIterator<Item = &'a str>,
        order: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut choices = Self::default();
        for instance in shown {
            choices.set(instance, true);
        }
        for instance in hidden {
            choices.set(instance, false);
        }
        for instance in order {
            choices.remember_position(instance);
        }
        choices
    }

    /// The instances the user chose to show.
    pub fn shown(&self) -> &[String] {
        &self.shown
    }

    /// The instances the user chose to hide.
    pub fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// The saved order, including instances that are absent or hidden.
    pub fn order(&self) -> &[String] {
        &self.order
    }

    /// Providers that can show in the panel, in the user's order. Instances
    /// without a saved position follow the default driver order, then sort by id.
    pub fn ordered_providers<'a>(
        &self,
        snapshots: &'a [ServerProvider],
    ) -> Vec<ProviderLimits<'a>> {
        let mut items = providers(snapshots);
        items.sort_by_key(|item| self.order_key(item.instance_id, item.driver));
        items
    }

    /// Drops one visible instance onto another in the panel. The dragged
    /// instance takes the target's visible position, shifting the intervening
    /// ones. Hidden and unavailable instances keep their slots.
    pub fn move_provider(&mut self, snapshots: &[ServerProvider], from: &str, to: &str) -> bool {
        if from == to {
            return false;
        }
        let visible: Vec<_> = self
            .ordered_providers(snapshots)
            .into_iter()
            .filter(|item| self.is_visible(item))
            .map(|item| item.instance_id)
            .collect();
        let Some(source) = visible.iter().position(|id| *id == from) else {
            return false;
        };
        let Some(target) = visible.iter().position(|id| *id == to) else {
            return false;
        };

        // Reserve places for providers that cannot show right now, including
        // built-in instances the server hasn't reported at all.
        let mut known: Vec<_> = snapshots
            .iter()
            .map(|provider| (provider.instance_id.as_str(), provider.driver.as_deref()))
            .chain(DEFAULT_PROVIDER_ORDER.map(|id| (id, Some(id))))
            .collect();
        known.sort_by_key(|&(id, driver)| self.order_key(id, driver));
        for (id, _) in known {
            self.remember_position(id);
        }

        let mut reordered = visible.clone();
        let moved = reordered.remove(source);
        reordered.insert(target, moved);
        let mut reordered = reordered.into_iter();
        for id in &mut self.order {
            if visible.contains(&id.as_str())
                && let Some(next) = reordered.next()
            {
                *id = next.to_owned();
            }
        }
        true
    }

    fn remember_position(&mut self, id: &str) {
        if !id.is_empty() && !self.order.iter().any(|saved| saved == id) {
            self.order.push(id.to_owned());
        }
    }

    fn order_key<'a>(&self, id: &'a str, driver: Option<&str>) -> (usize, usize, &'a str) {
        let saved = self.order.iter().position(|saved| saved == id);
        let default = DEFAULT_PROVIDER_ORDER
            .iter()
            .position(|known| *known == driver.unwrap_or(id));
        (
            saved.unwrap_or(self.order.len()),
            default.unwrap_or(DEFAULT_PROVIDER_ORDER.len()),
            id,
        )
    }

    /// Whether `item` shows in the thread panel.
    pub fn is_visible(&self, item: &ProviderLimits) -> bool {
        !self.hidden.iter().any(|id| id == item.instance_id)
    }

    /// Shows or hides `instance` from now on, whatever its state.
    pub fn set(&mut self, instance: &str, visible: bool) {
        self.shown.retain(|id| id != instance);
        self.hidden.retain(|id| id != instance);
        let list = if visible {
            &mut self.shown
        } else {
            &mut self.hidden
        };
        list.push(instance.to_owned());
    }
}

/// The share used to one decimal place. Reserve 100 for an exhausted window.
pub fn percent(used_percent: f64) -> f64 {
    if used_percent.is_nan() {
        return 0.;
    }
    if 100. <= used_percent {
        return 100.;
    }
    (used_percent.max(0.) * 10.).round().min(999.) / 10.
}

fn kind_name(kind: WindowKind, locale: Locale) -> Option<&'static str> {
    Some(match (kind, locale) {
        (WindowKind::Session, Locale::English) => "Session",
        (WindowKind::Session, Locale::Korean) => "세션",
        (WindowKind::Weekly, Locale::English) => "Weekly",
        (WindowKind::Weekly, Locale::Korean) => "주간",
        (WindowKind::Monthly, Locale::English) => "Monthly",
        (WindowKind::Monthly, Locale::Korean) => "월간",
        (WindowKind::Other, _) => return None,
    })
}

/// A window's name in the popover: "Weekly · Fable", or the provider's own
/// label for a kind tern does not name.
pub fn label(window: &UsageWindow, locale: Locale) -> String {
    match (kind_name(window.kind, locale), scope(window)) {
        (Some(kind), Some(scope)) => format!("{kind} · {scope}"),
        (Some(kind), None) => kind.to_owned(),
        (None, _) => window.label.clone(),
    }
}

/// The period alone when the window is shown under a model group heading.
pub fn period_label(window: &UsageWindow, locale: Locale) -> String {
    kind_name(window.kind, locale).map_or_else(
        || {
            window
                .label
                .split(" · ")
                .next()
                .unwrap_or_default()
                .to_owned()
        },
        str::to_owned,
    )
}

/// A window's name, short: the models it is for, else its
/// kind.
pub fn short_label(window: &UsageWindow, locale: Locale) -> String {
    scope(window)
        .or_else(|| kind_name(window.kind, locale).map(str::to_owned))
        .unwrap_or_else(|| window.label.clone())
}

/// A length of time to the minute: "3d 4h", "2h 10m", "2h", "45m".
pub fn duration(seconds: i64, locale: Locale) -> String {
    let seconds = seconds.max(0);
    let (days, hours, minutes) = (seconds / DAY, seconds % DAY / HOUR, seconds % HOUR / MINUTE);
    let (d, h, m) = match locale {
        Locale::English => ("d", "h", "m"),
        Locale::Korean => ("일", "시간", "분"),
    };
    if days > 0 {
        if hours > 0 {
            format!("{days}{d} {hours}{h}")
        } else {
            format!("{days}{d}")
        }
    } else if hours > 0 {
        if minutes > 0 {
            format!("{hours}{h} {minutes}{m}")
        } else {
            format!("{hours}{h}")
        }
    } else {
        format!("{minutes}{m}")
    }
}

/// When a window resets, from `now` in `zone`: "resets in 2h 10m" within a
/// day, "resets Mon 09:00" within a week, "resets 12/7 09:00" after that.
/// `None` when `resets_at` does not parse.
pub fn resets(resets_at: &str, now: Timestamp, zone: &TimeZone, locale: Locale) -> Option<String> {
    let at = resets_at.parse::<Timestamp>().ok()?;
    let left = at.as_second() - now.as_second();
    let zoned = at.to_zoned_datetime(zone.clone());
    Some(match locale {
        Locale::English if left <= 0 => "resets now".to_owned(),
        Locale::English if left < MINUTE => "resets momentarily".to_owned(),
        Locale::English if left < DAY => format!("resets in {}", duration(left, locale)),
        Locale::English if left < 7 * DAY => {
            format!("resets {}", zoned.strftime("%a %H:%M"))
        }
        Locale::English => format!("resets {}", zoned.strftime("%-m/%-d %H:%M")),
        Locale::Korean if left <= 0 => "지금 재설정".to_owned(),
        Locale::Korean if left < MINUTE => "곧 재설정".to_owned(),
        Locale::Korean if left < DAY => format!("{} 후 재설정", duration(left, locale)),
        Locale::Korean if left < 7 * DAY => {
            format!("{} {} 재설정", weekday_ko(&zoned), zoned.strftime("%H:%M"))
        }
        Locale::Korean => format!(
            "{}월 {}일 {} 재설정",
            zoned.month(),
            zoned.day(),
            zoned.strftime("%H:%M")
        ),
    })
}

fn weekday_ko(at: &ZonedDateTime) -> &'static str {
    use jiff::civil::Weekday;
    match at.weekday() {
        Weekday::Monday => "월요일",
        Weekday::Tuesday => "화요일",
        Weekday::Wednesday => "수요일",
        Weekday::Thursday => "목요일",
        Weekday::Friday => "금요일",
        Weekday::Saturday => "토요일",
        Weekday::Sunday => "일요일",
    }
}

/// When the limits were last read: "checked just now", "checked 30s ago",
/// "checked 5m ago", "checked 2h ago", then the day and time. `None` when
/// `checked_at` does not parse.
pub fn checked(
    checked_at: &str,
    now: Timestamp,
    zone: &TimeZone,
    locale: Locale,
) -> Option<String> {
    let at = checked_at.parse::<Timestamp>().ok()?;
    let ago = now.as_second() - at.as_second();
    Some(match locale {
        Locale::English if ago < 1 => "Checked just now".to_owned(),
        Locale::English if ago < MINUTE => format!("Checked {ago}s ago"),
        Locale::English if ago < DAY => format!("Checked {} ago", duration(ago, locale)),
        Locale::Korean if ago < 1 => "방금 확인".to_owned(),
        Locale::Korean if ago < MINUTE => format!("{ago}초 전 확인"),
        Locale::Korean if ago < DAY => format!("{} 전 확인", duration(ago, locale)),
        _ => {
            let when = timestamps::day_aware(checked_at, now, zone, locale)?;
            match locale {
                Locale::English => format!("Checked {when}"),
                Locale::Korean => format!("{when} 확인"),
            }
        }
    })
}

/// [`resets`] for now, in the system's time zone.
pub fn resets_now(resets_at: &str, locale: Locale) -> Option<String> {
    resets(resets_at, Timestamp::now(), &TimeZone::system(), locale)
}

/// [`checked`] for now, in the system's time zone.
pub fn checked_now(checked_at: &str, locale: Locale) -> Option<String> {
    checked(checked_at, Timestamp::now(), &TimeZone::system(), locale)
}

/// How long after a refresh of a server's limits the details may refresh
/// them again on their own, as upstream's usage page waits. Each refresh
/// reads the providers' sign-ins again, so they do not run more often.
pub const AUTO_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Refreshes of one server's limits: one runs at a time, and those tern
/// starts on its own wait [`AUTO_REFRESH_INTERVAL`] after the last one, as
/// `refreshUsageLimits` in `upstream/packages/client-runtime/src/state/usage.ts`
/// does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LimitsRefresh {
    /// The refresh out now, and whether the user asked for it.
    running: Option<bool>,
    /// When one may start on its own again.
    automatic_after: Option<Instant>,
    /// A reset owes a new reading, even if another read began before it.
    reset_due: bool,
}

impl LimitsRefresh {
    /// Whether to send a refresh the user asked for. One already out answers
    /// for it, and its end then shows as theirs.
    pub fn start(&mut self) -> bool {
        let send = self.running.is_none();
        self.running = Some(true);
        if send {
            self.reset_due = false;
        }
        send
    }

    /// Whether to send a refresh tern starts on its own at `now`.
    pub fn start_automatic(&mut self, now: Instant) -> bool {
        if self.running.is_some() || self.automatic_after.is_some_and(|after| now < after) {
            return false;
        }
        self.running = Some(false);
        self.reset_due = false;
        true
    }

    /// When the periodic timer should wake, with its first tick one interval out.
    /// A running refresh will set the next deadline when it ends.
    pub fn automatic_wait(&self, now: Instant) -> Option<Duration> {
        self.running.is_none().then(|| {
            self.automatic_after.map_or(AUTO_REFRESH_INTERVAL, |after| {
                after.saturating_duration_since(now)
            })
        })
    }

    /// Notes the refresh out ending at `now`. Returns whether the user asked
    /// for it, so its failure is theirs to see.
    pub fn finish(&mut self, now: Instant) -> bool {
        self.automatic_after = Some(now + AUTO_REFRESH_INTERVAL);
        self.running.take().unwrap_or(false)
    }

    pub fn note_reset(&mut self) {
        self.reset_due = true;
    }

    /// Whether to send the refresh owed by a reset, which
    /// does not wait out [`AUTO_REFRESH_INTERVAL`]: the numbers shown are
    /// wrong from that moment.
    pub fn start_at_reset(&mut self) -> bool {
        if self.running.is_some() || !std::mem::take(&mut self.reset_due) {
            return false;
        }
        self.running = Some(false);
        true
    }

    /// Whether a refresh the user asked for is out.
    pub fn is_shown(&self) -> bool {
        self.running == Some(true)
    }
}

/// How long after a window resets tern reads the limits again, so the
/// provider has started the new window by then.
pub const AFTER_RESET: Duration = Duration::from_secs(2);

/// The soonest time after `now` at which a window of `providers` resets.
pub fn next_reset(providers: &[ServerProvider], now: Timestamp) -> Option<Timestamp> {
    providers
        .iter()
        .filter_map(|provider| provider.usage_limits.as_ref())
        .flat_map(|limits| &limits.windows)
        .filter_map(|window| window.resets_at.as_deref()?.parse::<Timestamp>().ok())
        .filter(|at| *at > now)
        .min()
}

/// Once a scheduled window crosses its boundary, a provider update during the
/// grace period must not cancel the read that was due for that window.
pub fn scheduled_reset(
    providers: &[ServerProvider],
    now: Timestamp,
    scheduled: Option<Timestamp>,
) -> Option<Timestamp> {
    scheduled
        .filter(|at| *at <= now)
        .or_else(|| next_reset(providers, now))
}

/// Shows the windows of `providers` whose reset time has passed by `now` as
/// reset, with nothing used, until the server reads them again: the old
/// numbers are wrong from that moment. Returns whether any window changed.
pub fn clear_passed_resets(providers: &mut [ServerProvider], now: Timestamp) -> bool {
    let mut changed = false;
    for window in providers
        .iter_mut()
        .filter_map(|provider| provider.usage_limits.as_mut())
        .flat_map(|limits| &mut limits.windows)
    {
        let passed = window
            .resets_at
            .as_deref()
            .and_then(|at| at.parse::<Timestamp>().ok())
            .is_some_and(|at| at <= now);
        if passed {
            window.used_percent = 0.;
            window.resets_at = None;
            changed = true;
        }
    }
    changed
}

/// The time left until `at`, as [`duration`] spells it, or `None` when `at`
/// does not parse.
pub fn until_now(at: &str, locale: Locale) -> Option<String> {
    let at = at.parse::<Timestamp>().ok()?;
    Some(duration(
        at.as_second() - Timestamp::now().as_second(),
        locale,
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn window(id: &str, kind: &str, label: &str) -> UsageWindow {
        serde_json::from_value(json!({
            "id": id, "kind": kind, "label": label, "usedPercent": 10,
        }))
        .unwrap()
    }

    fn ids<'a>(windows: &[&'a UsageWindow]) -> Vec<&'a str> {
        windows.iter().map(|window| window.id.as_str()).collect()
    }

    #[test]
    fn session_summary_ignores_weekly_limits_and_other_antigravity_models() {
        let windows = [
            window("claude-5h", "session", "Session · Claude"),
            window("gemini-weekly", "weekly", "Weekly · Gemini"),
            window("gemini-5h", "session", "Session · Gemini"),
        ];
        let mut provider = ProviderLimits {
            instance_id: "google",
            driver: Some("antigravity"),
            name: "Antigravity",
            state: LimitsState::Windows(ordered(&windows)),
            limits: None,
        };
        let session_id = |model| session_window(&provider, model).map(|window| window.id.as_str());
        assert_eq!(session_id(Some("claude-sonnet-5-5")), Some("claude-5h"));
        assert_eq!(session_id(Some("gemini-4-neon")), Some("gemini-5h"));
        assert_eq!(session_id(Some("unrecognized-model")), None);

        provider.state = LimitsState::Windows(ordered(&windows[..2]));
        assert!(session_window(&provider, Some("gemini-4-neon")).is_none());
    }

    #[test]
    fn session_summary_uses_the_provider_wide_session() {
        let windows = [
            window("weekly", "weekly", "Weekly"),
            window("opus-5h", "session", "Session · Opus"),
            window("session", "session", "Session"),
        ];
        let provider = ProviderLimits {
            instance_id: "claude",
            driver: Some("claude"),
            name: "Claude",
            state: LimitsState::Windows(ordered(&windows)),
            limits: None,
        };
        assert_eq!(
            session_window(&provider, Some("claude-sonnet-5-5")).map(|window| window.id.as_str()),
            Some("session")
        );
    }

    #[test]
    fn windows_go_session_weekly_then_model_specific() {
        let fable = window("seven_day_fable", "weekly", "Weekly · Fable");
        let mut scoped = window("gpt", "session", "Session");
        scoped.model_ids = Some(vec!["gpt-5".into()]);
        let windows = [
            fable,
            window("monthly", "monthly", "Monthly spend"),
            window("seven_day", "weekly", "Weekly"),
            scoped,
            window("credits", "later-kind", "Credits"),
            window("five_hour", "session", "Session"),
        ];
        assert_eq!(
            ids(&ordered(&windows)),
            [
                "five_hour",
                "seven_day",
                "monthly",
                "credits",
                "gpt",
                "seven_day_fable"
            ],
        );
    }

    #[test]
    fn windows_alike_keep_the_servers_order() {
        let windows = [
            window("b", "weekly", "Weekly"),
            window("a", "weekly", "Weekly"),
        ];
        assert_eq!(ids(&ordered(&windows)), ["b", "a"]);
    }

    #[test]
    fn labels_name_the_kind_and_the_models() {
        let fable = window("seven_day_fable", "weekly", "Weekly · Fable");
        assert_eq!(label(&fable, Locale::English), "Weekly · Fable");
        assert_eq!(label(&fable, Locale::Korean), "주간 · Fable");
        assert_eq!(short_label(&fable, Locale::Korean), "Fable");
        assert_eq!(period_label(&fable, Locale::Korean), "주간");
        let session = window("five_hour", "session", "Session");
        assert_eq!(short_label(&session, Locale::Korean), "세션");
        let mut antigravity = window("gemini-5h", "session", "Session · Gemini");
        antigravity.window_duration_mins = Some(300);
        assert_eq!(period_label(&antigravity, Locale::Korean), "세션");
        assert_eq!(period_label(&antigravity, Locale::English), "Session");
        let other = window("credits", "other", "Credits");
        assert_eq!(label(&other, Locale::Korean), "Credits");
    }

    #[test]
    fn a_window_warns_from_eighty_percent_and_is_urgent_from_ninety() {
        assert_eq!(status(0.), Status::Ok);
        assert_eq!(status(79.4), Status::Ok);
        // The color goes by the percent shown, which rounds.
        assert_eq!(status(79.96), Status::Warning);
        assert_eq!(status(80.), Status::Warning);
        assert_eq!(status(89.4), Status::Warning);
        assert_eq!(status(89.6), Status::Warning);
        assert_eq!(status(89.96), Status::Urgent);
        assert_eq!(status(90.), Status::Urgent);
        assert_eq!(status(130.), Status::Urgent);
        assert_eq!(status(f64::NAN), Status::Ok);
    }

    fn used(id: &str, kind: &str, label: &str, used_percent: f64) -> UsageWindow {
        let mut window = window(id, kind, label);
        window.used_percent = used_percent;
        window
    }

    fn headline_id(windows: &[UsageWindow]) -> Option<&str> {
        headline(&ordered(windows)).map(|window| window.id.as_str())
    }

    #[test]
    fn the_bar_shows_the_window_for_all_models_used_most() {
        let windows = [
            used("seven_day_fable", "weekly", "Weekly · Fable", 97.),
            used("seven_day", "weekly", "Weekly", 41.),
            used("five_hour", "session", "Session", 28.4),
        ];
        assert_eq!(headline_id(&windows), Some("seven_day"));
        // Of windows used alike, the first in order: the session.
        let alike = [
            used("seven_day", "weekly", "Weekly", 40.),
            used("five_hour", "session", "Session", 40.02),
        ];
        assert_eq!(headline_id(&alike), Some("five_hour"));
    }

    #[test]
    fn the_bar_falls_back_to_windows_for_some_models_only() {
        let windows = [
            used("fable", "weekly", "Weekly · Fable", 12.),
            used("opus", "weekly", "Weekly · Opus", 51.),
        ];
        assert_eq!(headline_id(&windows), Some("opus"));
        assert_eq!(headline_id(&[]), None);
    }

    #[test]
    fn an_urgent_window_for_some_models_shows_beside_a_calm_headline() {
        let alert = |windows: &[UsageWindow]| {
            scoped_alert(&ordered(windows)).map(|window| window.id.clone())
        };
        let calm = used("seven_day", "weekly", "Weekly", 41.);
        let fable = used("fable", "weekly", "Weekly · Fable", 95.);
        let opus = used("opus", "weekly", "Weekly · Opus", 92.);
        assert_eq!(
            alert(&[calm.clone(), opus.clone(), fable.clone()]).as_deref(),
            Some("fable")
        );
        // Only an urgent one; a warning shows in the popover alone.
        let warning = used("fable", "weekly", "Weekly · Fable", 85.);
        assert_eq!(alert(&[calm.clone(), warning]), None);
        // An urgent headline already says it.
        let urgent = used("seven_day", "weekly", "Weekly", 93.);
        assert_eq!(alert(&[urgent, fable.clone()]), None);
        // When the headline is itself for some models, it is not named twice.
        assert_eq!(
            alert(&[used("fable", "weekly", "Weekly · Fable", 70.)]),
            None
        );
        assert_eq!(
            alert(&[opus, used("fable", "weekly", "Weekly · Fable", 30.)]),
            None
        );
    }

    #[test]
    fn shares_round_to_tenths_and_reserve_one_hundred_for_exhaustion() {
        assert_eq!(percent(64.90), 64.9);
        assert_eq!(percent(99.39), 99.4);
        assert_eq!(percent(99.99), 99.9);
        assert_eq!(percent(100.), 100.);
        assert_eq!(percent(-3.), 0.);
        assert_eq!(percent(130.), 100.);
        assert_eq!(percent(f64::NAN), 0.);
    }

    fn reset(at: &str, locale: Locale) -> Option<String> {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        // Monday 30 November 2026, 12:00 in Seoul.
        let now = "2026-11-30T03:00:00Z".parse().unwrap();
        resets(at, now, &zone, locale)
    }

    #[test]
    fn resets_count_minutes_and_hours_within_a_day() {
        let en = |at| reset(at, Locale::English);
        assert_eq!(en("2026-11-30T03:45:30Z").as_deref(), Some("resets in 45m"));
        assert_eq!(
            en("2026-11-30T05:10:00Z").as_deref(),
            Some("resets in 2h 10m")
        );
        assert_eq!(en("2026-11-30T05:00:00Z").as_deref(), Some("resets in 2h"));
        assert_eq!(
            en("2026-12-01T02:59:00Z").as_deref(),
            Some("resets in 23h 59m")
        );
        let ko = |at| reset(at, Locale::Korean);
        assert_eq!(
            ko("2026-11-30T05:10:00Z").as_deref(),
            Some("2시간 10분 후 재설정")
        );
    }

    #[test]
    fn resets_name_the_day_within_a_week_and_the_date_after() {
        let en = |at| reset(at, Locale::English);
        // Thursday 09:00 in Seoul.
        assert_eq!(
            en("2026-12-03T00:00:00Z").as_deref(),
            Some("resets Thu 09:00")
        );
        assert_eq!(
            en("2026-12-14T00:00:00Z").as_deref(),
            Some("resets 12/14 09:00")
        );
        let ko = |at| reset(at, Locale::Korean);
        assert_eq!(
            ko("2026-12-03T00:00:00Z").as_deref(),
            Some("목요일 09:00 재설정")
        );
        assert_eq!(
            ko("2026-12-14T00:00:00Z").as_deref(),
            Some("12월 14일 09:00 재설정")
        );
    }

    #[test]
    fn a_reset_that_passed_or_is_seconds_away_says_so() {
        assert_eq!(
            reset("2026-11-30T02:00:00Z", Locale::English).as_deref(),
            Some("resets now")
        );
        assert_eq!(
            reset("2026-11-30T03:00:00Z", Locale::Korean).as_deref(),
            Some("지금 재설정")
        );
        assert_eq!(
            reset("2026-11-30T03:00:30Z", Locale::English).as_deref(),
            Some("resets momentarily")
        );
        assert_eq!(reset("soon", Locale::English), None);
    }

    #[test]
    fn durations_drop_the_smaller_unit_past_a_day() {
        assert_eq!(
            duration(3 * DAY + 4 * HOUR + 59 * MINUTE, Locale::English),
            "3d 4h"
        );
        assert_eq!(duration(2 * DAY, Locale::Korean), "2일");
        assert_eq!(duration(-5, Locale::English), "0m");
    }

    #[test]
    fn checks_read_as_a_while_ago_then_as_a_time() {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        let now = "2026-11-30T03:00:00Z".parse().unwrap();
        let shown = |at, locale| checked(at, now, &zone, locale);
        assert_eq!(
            shown("2026-11-30T03:00:00Z", Locale::English).as_deref(),
            Some("Checked just now")
        );
        assert_eq!(
            shown("2026-11-30T02:59:30Z", Locale::English).as_deref(),
            Some("Checked 30s ago")
        );
        assert_eq!(
            shown("2026-11-30T02:59:59Z", Locale::Korean).as_deref(),
            Some("1초 전 확인")
        );
        assert_eq!(
            shown("2026-11-30T02:55:00Z", Locale::Korean).as_deref(),
            Some("5분 전 확인")
        );
        assert_eq!(
            shown("2026-11-28T05:04:00Z", Locale::English).as_deref(),
            Some("Checked 11/28 2:04 PM")
        );
    }

    #[test]
    fn automatic_refreshes_wait_after_the_last_one() {
        let start = Instant::now();
        let mut refresh = LimitsRefresh::default();
        assert!(refresh.start_automatic(start));
        // One runs at a time.
        assert!(!refresh.start_automatic(start));
        assert!(!refresh.finish(start));
        let soon = start + AUTO_REFRESH_INTERVAL - Duration::from_secs(1);
        assert!(!refresh.start_automatic(soon));
        assert!(refresh.start_automatic(start + AUTO_REFRESH_INTERVAL));
    }

    #[test]
    fn each_connected_server_rearms_its_own_timer_after_a_read() {
        let start = Instant::now();
        let mut shown = LimitsRefresh::default();
        let mut background = LimitsRefresh::default();
        let first_tick = start + background.automatic_wait(start).unwrap();
        assert!(shown.start());
        assert!(shown.finish(start + Duration::from_secs(30)));
        assert!(background.start_automatic(first_tick));
        assert_eq!(background.automatic_wait(first_tick), None);
        assert!(!shown.start_automatic(first_tick));
        assert_eq!(
            shown.automatic_wait(first_tick),
            Some(Duration::from_secs(30))
        );

        let answered = first_tick + Duration::from_secs(2);
        assert!(!background.finish(answered));
        let next_tick = answered + background.automatic_wait(answered).unwrap();
        assert_eq!(next_tick, answered + AUTO_REFRESH_INTERVAL);
        assert!(background.start_automatic(next_tick));
    }

    #[test]
    fn the_user_can_refresh_at_any_time() {
        let start = Instant::now();
        let mut refresh = LimitsRefresh::default();
        assert!(refresh.start());
        assert!(refresh.is_shown());
        assert!(refresh.finish(start));
        assert!(!refresh.is_shown());
        // Even right after another.
        assert!(refresh.start());
        // And it holds off the automatic one after it.
        assert!(refresh.finish(start));
        assert!(!refresh.start_automatic(start + Duration::from_secs(60)));
    }

    #[test]
    fn asking_during_an_automatic_refresh_waits_for_it() {
        let start = Instant::now();
        let mut refresh = LimitsRefresh::default();
        assert!(refresh.start_automatic(start));
        assert!(!refresh.is_shown());
        // Not sent again, but its end is the user's.
        assert!(!refresh.start());
        assert!(refresh.is_shown());
        assert!(refresh.finish(start));
    }

    fn provider(value: serde_json::Value) -> ServerProvider {
        let mut base = json!({
            "instanceId": "claudeAgent",
            "driver": "claudeAgent",
            "displayName": "Claude",
            "enabled": true,
            "installed": true,
            "status": "ready",
            "auth": { "status": "authenticated" },
            "models": [],
        });
        base.as_object_mut()
            .unwrap()
            .extend(value.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    fn states(list: &[ServerProvider]) -> Vec<LimitsState<'_>> {
        providers(list).into_iter().map(|item| item.state).collect()
    }

    #[test]
    fn only_connected_providers_with_limits_get_an_item() {
        let with = provider(json!({
            "usageLimits": { "checkedAt": "2026-11-30T03:00:00Z", "windows": [
                { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 95 },
                { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 30 },
            ]},
        }));
        let without = provider(json!({ "instanceId": "codex" }));
        let signed_out = provider(json!({
            "instanceId": "codex",
            "auth": { "status": "unauthenticated" },
        }));
        let disabled = provider(json!({ "enabled": false, "usageLimits": {
            "checkedAt": "2026-11-30T03:00:00Z", "windows": [] } }));
        let list = [with, without, signed_out, disabled];
        let shown = providers(&list);
        assert_eq!(shown.len(), 1);
        let LimitsState::Windows(windows) = &shown[0].state else {
            panic!("expected windows, got {:?}", shown[0].state);
        };
        assert_eq!(ids(windows), ["five_hour", "seven_day"]);
    }

    #[test]
    fn an_account_without_limits_gets_no_item_unless_it_links_a_usage_page() {
        let unsupported = |external: serde_json::Value| {
            let mut limits = json!({
                "checkedAt": "2026-11-30T03:00:00Z",
                "windows": [],
                "unavailable": { "reason": "unsupported", "message": "API key" },
            });
            if !external.is_null() {
                limits["externalUsage"] = external;
            }
            provider(json!({ "usageLimits": limits }))
        };
        assert_eq!(states(&[unsupported(json!(null))]), []);
        assert_eq!(
            states(&[unsupported(
                json!({ "label": "Console", "url": "https://example.com" })
            )]),
            [LimitsState::Unavailable(Some("API key"))],
        );
    }

    #[test]
    fn an_instance_listed_twice_gets_one_item() {
        let first = provider(json!({ "usageLimits": {
            "checkedAt": "2026-11-30T03:00:00Z", "windows": [] } }));
        let again = provider(json!({ "displayName": "Claude again", "usageLimits": {
            "checkedAt": "2026-11-30T03:00:00Z", "windows": [] } }));
        let list = [first, again];
        let shown = providers(&list);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].name, "Claude");
    }

    fn signed_out(instance: &str) -> ServerProvider {
        provider(json!({ "instanceId": instance, "auth": { "status": "unauthenticated" } }))
    }

    fn reporting(instance: &str) -> ServerProvider {
        provider(json!({ "instanceId": instance, "usageLimits": {
            "checkedAt": "2026-11-30T03:00:00Z",
            "windows": [{ "id": "w", "kind": "weekly", "label": "Weekly", "usedPercent": 5 }],
        } }))
    }

    fn visible(list: &[ServerProvider], choices: &ProviderChoices) -> Vec<String> {
        choices
            .ordered_providers(list)
            .iter()
            .filter(|item| choices.is_visible(item))
            .map(|item| item.instance_id.to_owned())
            .collect()
    }

    #[test]
    fn default_order_uses_the_driver_then_the_instance_id() {
        let mut codex = reporting("work-codex");
        codex.driver = Some("codex".into());
        let mut antigravity = reporting("google");
        antigravity.driver = Some("antigravity".into());
        let mut cursor = reporting("cursor");
        cursor.driver = Some("cursor".into());
        let mut list = [cursor, reporting("claudeAgent"), antigravity, codex];
        let choices = ProviderChoices::default();
        let expected = ["work-codex", "claudeAgent", "google", "cursor"];
        assert_eq!(visible(&list, &choices), expected);
        list.reverse();
        assert_eq!(visible(&list, &choices), expected);
    }

    #[test]
    fn moving_visible_providers_keeps_the_slots_of_missing_and_hidden_providers() {
        let mut choices = ProviderChoices::default();
        let mut codex = reporting("codex");
        codex.driver = Some("codex".into());
        let mut antigravity = reporting("antigravity");
        antigravity.driver = Some("antigravity".into());
        let mut other = reporting("cursor");
        other.driver = Some("cursor".into());
        choices.set("cursor", false);

        let list = [antigravity.clone(), other.clone(), codex.clone()];
        assert!(choices.move_provider(&list, "antigravity", "codex"));
        assert_eq!(visible(&list, &choices), ["antigravity", "codex"]);
        assert!(!choices.move_provider(&list, "codex", "claudeAgent"));
        assert!(!choices.move_provider(&list, "codex", "cursor"));
        assert!(!choices.move_provider(&list, "codex", "codex"));
        let all = [other, codex, antigravity, reporting("claudeAgent")];
        assert_eq!(
            visible(&all, &choices),
            ["antigravity", "claudeAgent", "codex"]
        );

        let mut signed_out = all.clone();
        signed_out[3] = self::signed_out("claudeAgent");
        assert!(choices.move_provider(&signed_out, "antigravity", "codex"));
        assert_eq!(visible(&signed_out, &choices), ["codex", "antigravity"]);
        choices.set("cursor", true);
        assert_eq!(
            visible(&all, &choices),
            ["codex", "claudeAgent", "antigravity", "cursor"]
        );
    }

    #[test]
    fn connected_providers_show_unless_the_user_hid_them() {
        let needs_access = provider(json!({ "instanceId": "cursor", "usageLimits": {
            "checkedAt": "2026-11-30T03:00:00Z", "windows": [], "needsUsageAccess": true } }));
        let unavailable = provider(json!({ "instanceId": "opencode", "usageLimits": {
            "checkedAt": "2026-11-30T03:00:00Z", "windows": [],
            "unavailable": { "reason": "probeFailed" } } }));
        let list = [
            reporting("claudeAgent"),
            signed_out("grok"),
            needs_access,
            unavailable,
        ];
        let mut choices = ProviderChoices::default();
        // One signed out is not connected, so it never shows, even when chosen.
        assert_eq!(
            visible(&list, &choices),
            ["claudeAgent", "cursor", "opencode"]
        );
        choices.set("grok", true);
        choices.set("claudeAgent", false);
        assert_eq!(visible(&list, &choices), ["cursor", "opencode"]);
        // A hidden provider stays hidden whatever state it is in later, and
        // one that signs out leaves the bar.
        let list = [reporting("grok"), reporting("claudeAgent")];
        assert_eq!(visible(&list, &choices), ["grok"]);
        let list = [signed_out("grok"), reporting("claudeAgent")];
        choices.set("claudeAgent", true);
        assert_eq!(visible(&list, &choices), ["claudeAgent"]);
    }

    #[test]
    fn the_next_reset_is_the_soonest_one_still_ahead() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap();
        let window = |id: &str, used: f64, resets: &str| json!({ "id": id, "kind": "session", "label": id, "usedPercent": used, "resetsAt": resets });
        let mut providers = vec![
            provider(
                json!({ "usageLimits": { "checkedAt": "2026-12-01T09:00:00Z", "windows": [
                window("five_hour", 100., "2026-12-01T10:00:00Z"),
                window("seven_day", 40., "2026-12-05T10:00:00Z"),
            ] } }),
            ),
            provider(json!({ "instanceId": "codex", "usageLimits": {
                "checkedAt": "2026-12-01T09:00:00Z",
                "windows": [window("primary", 20., "2026-12-01T09:30:00Z")],
            } })),
        ];
        let now = at("2026-12-01T09:10:00Z");
        assert_eq!(
            next_reset(&providers, now),
            Some(at("2026-12-01T09:30:00Z"))
        );
        // Nothing passed yet, so nothing changes.
        assert!(!clear_passed_resets(&mut providers, now));

        // At 10:05 Codex's and Claude's sessions have reset; the week has not.
        let later = at("2026-12-01T10:05:00Z");
        assert_eq!(
            next_reset(&providers, later),
            Some(at("2026-12-05T10:00:00Z"))
        );
        assert!(clear_passed_resets(&mut providers, later));
        let used: Vec<f64> = providers
            .iter()
            .flat_map(|provider| &provider.usage_limits.as_ref().unwrap().windows)
            .map(|window| window.used_percent)
            .collect();
        assert_eq!(used, [0., 40., 0.]);
        assert!(!clear_passed_resets(&mut providers, later));
    }

    #[test]
    fn a_refresh_at_a_reset_does_not_wait_out_the_interval() {
        let now = Instant::now();
        let mut refresh = LimitsRefresh::default();
        assert!(refresh.start_automatic(now));
        refresh.note_reset();
        assert!(!refresh.start_at_reset());
        assert!(!refresh.finish(now));
        // Even an in-flight read that may have started before the reset does
        // not lose the reset. It bypasses the periodic deadline once.
        assert!(!refresh.start_automatic(now));
        assert!(refresh.start_at_reset());
        assert!(!refresh.start_at_reset());
        assert!(!refresh.start_automatic(now + AUTO_REFRESH_INTERVAL));
        assert!(!refresh.finish(now));
        assert!(!refresh.start_at_reset());
    }

    #[test]
    fn a_provider_update_in_the_reset_grace_period_keeps_the_due_read() {
        let reset: Timestamp = "2026-12-01T10:00:00Z".parse().unwrap();
        let later: Timestamp = "2026-12-01T15:00:00Z".parse().unwrap();
        let providers = [provider(
            json!({"instanceId": "agy", "driver": "antigravity",
                "usageLimits": { "checkedAt": reset.to_string(), "windows": [
                    { "id": "gemini_5h", "kind": "session", "label": "Session · Gemini",
                      "usedPercent": 5, "resetsAt": later.to_string() }
                ] }
            }),
        )];
        let midway = reset + Duration::from_secs(1);
        assert_eq!(
            scheduled_reset(&providers, midway, Some(reset)),
            Some(reset)
        );
        assert_eq!(scheduled_reset(&providers, midway, None), Some(later));
        let before = reset - Duration::from_secs(1);
        assert_eq!(
            scheduled_reset(&providers, before, Some(reset)),
            Some(later)
        );
    }

    #[test]
    fn choices_keep_one_entry_per_instance() {
        let choices = ProviderChoices::from_keys(
            ["codex", "grok", "codex"],
            ["grok"],
            ["grok", "codex", "grok", ""],
        );
        assert_eq!(choices.shown(), ["codex"]);
        assert_eq!(choices.hidden(), ["grok"]);
        let mut choices = choices;
        choices.set("grok", true);
        assert_eq!(choices.shown(), ["codex", "grok"]);
        assert!(choices.hidden().is_empty());
        assert_eq!(choices.order(), ["grok", "codex"]);
    }

    #[test]
    fn access_failures_and_empty_reports_say_why() {
        let limits = |extra: serde_json::Value| {
            let mut limits = json!({ "checkedAt": "2026-11-30T03:00:00Z", "windows": [] });
            limits
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            provider(json!({ "usageLimits": limits }))
        };
        assert_eq!(
            states(&[limits(json!({ "needsUsageAccess": true }))]),
            [LimitsState::NeedsAccess]
        );
        assert_eq!(
            states(&[limits(
                json!({ "unavailable": { "reason": "probeFailed" } })
            )]),
            [LimitsState::Unavailable(None)]
        );
        assert_eq!(states(&[limits(json!({}))]), [LimitsState::Empty]);
        // A failed check that kept its last windows still shows them.
        let kept = limits(json!({
            "unavailable": { "reason": "probeFailed" },
            "windows": [{ "id": "w", "kind": "weekly", "label": "Weekly", "usedPercent": 5 }],
        }));
        assert!(matches!(states(&[kept])[..], [LimitsState::Windows(_)]));
    }

    #[test]
    fn antigravity_scoped_windows_order_localize_and_pick_headline() {
        let agy = provider(json!({
            "instanceId": "antigravity",
            "driver": "antigravity",
            "displayName": "Antigravity",
            "usageLimits": {
                "checkedAt": "2026-12-07T00:00:00Z",
                "windows": [
                    { "id": "gemini_pro_weekly", "kind": "weekly", "label": "Weekly · Gemini Pro", "usedPercent": 82, "resetsAt": "2026-12-11T03:00:00Z", "windowDurationMins": 10080 },
                    { "id": "gemini_flash_5h", "kind": "session", "label": "Session · Gemini Flash", "usedPercent": 15, "resetsAt": "2026-12-07T04:10:00Z", "windowDurationMins": 300 },
                    { "id": "gemini_pro_5h", "kind": "session", "label": "Session · Gemini Pro", "usedPercent": 48, "resetsAt": "2026-12-07T02:45:00Z", "windowDurationMins": 300 },
                ],
            },
        }));
        let list = [agy];
        let shown = providers(&list);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].driver, Some("antigravity"));
        assert_eq!(shown[0].name, "Antigravity");
        let LimitsState::Windows(windows) = &shown[0].state else {
            panic!("expected windows, got {:?}", shown[0].state);
        };
        assert_eq!(
            ids(windows),
            ["gemini_flash_5h", "gemini_pro_5h", "gemini_pro_weekly"]
        );
        assert_eq!(label(windows[1], Locale::English), "Session · Gemini Pro");
        assert_eq!(label(windows[1], Locale::Korean), "세션 · Gemini Pro");
        assert_eq!(label(windows[2], Locale::English), "Weekly · Gemini Pro");
        assert_eq!(label(windows[2], Locale::Korean), "주간 · Gemini Pro");
        assert_eq!(status(windows[2].used_percent), Status::Warning);
        assert_eq!(
            headline(windows).map(|window| window.id.as_str()),
            Some("gemini_pro_weekly")
        );
    }
}
