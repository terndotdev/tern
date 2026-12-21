//! The Usage page's text, in English and Korean. How it reads is in
//! `docs/l10n.md`.

use gpui_kit::App;
use tern_l10n::Locale;
use tern_usage::merge::Behind;
use tern_usage::metric::Metric;
use tern_usage::period::Period;
use tern_usage::providers::PickerLabel;
use tern_usage::servers::{SelectionLabel, Status};

pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    pub usage: &'static str,
    pub open_usage: &'static str,
    pub close_usage: &'static str,
    pub refresh_usage: &'static str,
    pub refresh_limits: &'static str,
    pub period_label: fn(Period) -> &'static str,
    pub show_period: fn(Period) -> &'static str,
    pub metric_label: fn(Metric) -> &'static str,
    pub show_metric: fn(Metric) -> &'static str,
    pub providers_label: fn(&PickerLabel) -> String,
    pub all_providers: &'static str,
    pub servers_label: fn(&SelectionLabel) -> String,
    pub all_servers: &'static str,
    /// A server's status in the server menu, with the providers' names
    /// for one that is updating some.
    pub server_status: fn(&Status, &[&str]) -> String,
    pub no_servers: &'static str,
    pub partial_totals: &'static str,
    pub server_issue: &'static str,
    /// A server and why it could not report usage.
    pub server_error: fn(&str, &str) -> String,
    /// A server left out for its usage format, which side is behind and
    /// the format's version.
    pub server_mismatch: fn(&str, Behind, u32) -> String,
    pub counted_once: fn(&str) -> String,
    pub unselected: &'static str,
    pub unselected_hint: &'static str,
    pub servers_unread: &'static str,
    /// A server whose last answer stays in the totals, and why it could
    /// not answer again.
    pub server_showing_last: fn(&str, &str) -> String,
    /// A server left out of the totals, and why.
    pub server_left_out: fn(&str, &str) -> String,
    pub sessions: fn(&str) -> String,
    pub share_of_tokens: fn(&str) -> String,
    pub share_of_cost: fn(&str) -> String,
    pub token_count: fn(&str) -> String,
    pub api_estimate: &'static str,
    pub unpriced_note: fn(&str) -> String,
    pub daily_tokens: &'static str,
    pub hourly_tokens: &'static str,
    pub daily_cost: &'static str,
    pub hourly_cost: &'static str,
    pub totals: &'static str,
    pub processed_tokens: &'static str,
    pub cached_input: &'static str,
    pub uncached_input: &'static str,
    pub output: &'static str,
    pub cache_savings: &'static str,
    pub tokens_by_type: &'static str,
    pub cost_by_type: &'static str,
    pub cost_by_speed: &'static str,
    pub other: &'static str,
    pub standard: &'static str,
    pub fast: &'static str,
    pub ultrafast: &'static str,
    pub premium: &'static str,
    pub input: &'static str,
    pub cache_read: &'static str,
    pub cache_write: &'static str,
    pub breakdown: &'static str,
    pub model: &'static str,
    pub day: &'static str,
    pub hour: &'static str,
    pub cost: &'static str,
    pub share: &'static str,
    pub tokens: &'static str,
    pub total: &'static str,
    pub unpriced: &'static str,
    pub cost_per_million: &'static str,
    pub cache_hit: &'static str,
    pub unpriced_tokens: fn(&str) -> String,
    pub loading: &'static str,
    pub empty: &'static str,
    pub empty_hint: &'static str,
    pub empty_hidden_hint: &'static str,
    pub unread: &'static str,
    pub retry: &'static str,
    pub retry_hint: &'static str,
    pub unsupported: &'static str,
    pub unsupported_hint: &'static str,
    pub incompatible: &'static str,
    pub server_newer_hint: fn(u32) -> String,
    pub server_older_hint: fn(u32) -> String,
    pub offline: &'static str,
    pub offline_hint: &'static str,
    pub showing_last: fn(&str) -> String,
    pub needs_access: fn(&str) -> String,
    pub allow: &'static str,
    pub unread_provider: fn(&str) -> String,
    pub malformed: fn(u64) -> String,
    pub limits: Limits,
}

/// The limits tab's text, as upstream's `UsageLimitsPooled`.
pub struct Limits {
    pub empty: &'static str,
    pub resets_now: &'static str,
    pub resets_soon: &'static str,
    /// When a window resets, then how long until it.
    pub resets_at: fn(&str, &str) -> String,
    pub plan: &'static str,
    pub signed_in: &'static str,
    pub left_label: &'static str,
    pub resets: &'static str,
    pub even_pace: &'static str,
    pub even_pace_value: fn(u32) -> String,
    /// Why a line colors before it is nearly spent: its use so far, kept up,
    /// runs out before the reset.
    pub runs_out_early: &'static str,
    pub restores: &'static str,
    pub restores_value: fn(u32) -> String,
    pub cached: &'static str,
    /// The resets banked, with what they reset when the provider has
    /// several kinds.
    pub banked: fn(Option<&str>, u64) -> String,
    pub expires_in: fn(&str) -> String,
    pub use_credit: &'static str,
    pub using: &'static str,
    pub using_credit: &'static str,
    pub manage_usage: &'static str,
    pub chatgpt_hint: &'static str,
}

static EN: Text = Text {
    usage: "Usage",
    open_usage: "Open Usage",
    close_usage: "Close Usage",
    refresh_usage: "Refresh usage",
    refresh_limits: "Refresh limits",
    period_label: |period| match period {
        Period::Day => "Past 24h",
        Period::Week => "7 days",
        Period::Month => "30 days",
        Period::Quarter => "90 days",
    },
    show_period: |period| match period {
        Period::Day => "Show Usage for the Past 24 Hours",
        Period::Week => "Show Usage for 7 Days",
        Period::Month => "Show Usage for 30 Days",
        Period::Quarter => "Show Usage for 90 Days",
    },
    metric_label: |metric| match metric {
        Metric::Cost => "Cost",
        Metric::Tokens => "Tokens",
        Metric::Limits => "Limits",
    },
    show_metric: |metric| match metric {
        Metric::Cost => "Show Usage Cost",
        Metric::Tokens => "Show Usage Tokens",
        Metric::Limits => "Show Usage Limits",
    },
    providers_label: |label| match label {
        PickerLabel::All => "All providers".into(),
        PickerLabel::None => "No providers".into(),
        PickerLabel::One(name) => name.clone(),
        PickerLabel::Some(count) => format!("{count} providers"),
    },
    all_providers: "All providers",
    servers_label: |label| match label {
        SelectionLabel::All => "All servers".into(),
        SelectionLabel::One(name) => name.clone(),
        SelectionLabel::Some(0) => "No servers".into(),
        SelectionLabel::Some(1) => "1 server".into(),
        SelectionLabel::Some(count) => format!("{count} servers"),
    },
    all_servers: "All servers",
    server_status: |status, providers| match status {
        Status::Ready => "Ready".into(),
        Status::Scanning => "Scanning…".into(),
        Status::Refreshing => "Refreshing…".into(),
        Status::Updating(_) => format!("Updating {}…", providers.join(", ")),
        Status::Connecting => "Connecting…".into(),
        Status::Unavailable => "Unavailable".into(),
        Status::UpdateRequired => "Update required".into(),
    },
    no_servers: "No servers connected.",
    partial_totals: "Totals are partial while selected servers scan.",
    server_issue: "Some servers could not report usage",
    server_error: |server, error| format!("{server}: {error}"),
    server_mismatch: |server, behind, version| match behind {
        Behind::Server => format!(
            "{server} uses usage format {version}, so it is left out. Update the server to count it."
        ),
        Behind::Client => format!(
            "{server} uses usage format {version}, so it is left out. Update tern to count it."
        ),
    },
    counted_once: |sources| {
        format!("Counted once across servers sharing a transcript folder: {sources}")
    },
    unselected: "No servers selected",
    unselected_hint: "Pick servers in the server menu to see their usage.",
    servers_unread: "The selected servers couldn't report usage",
    server_showing_last: |server, reason| {
        format!("{server}: showing the last usage read. {reason}")
    },
    server_left_out: |server, reason| format!("{server}: its usage is left out. {reason}"),
    sessions: |count| {
        if count == "1" {
            "1 session".into()
        } else {
            format!("{count} sessions")
        }
    },
    share_of_tokens: |share| format!("{share} of tokens"),
    share_of_cost: |share| format!("{share} of cost"),
    token_count: |count| format!("{count} tokens"),
    api_estimate: "API estimate",
    unpriced_note: |share| {
        format!("The API estimate leaves out {share} of records, which have no known price.")
    },
    daily_tokens: "Daily processed tokens",
    hourly_tokens: "Hourly processed tokens",
    daily_cost: "Daily cost",
    hourly_cost: "Hourly cost",
    totals: "Totals",
    processed_tokens: "Processed tokens",
    cached_input: "Cached input",
    uncached_input: "Uncached input",
    output: "Output",
    cache_savings: "Cache savings",
    tokens_by_type: "Tokens by type",
    cost_by_type: "Cost by type",
    cost_by_speed: "Cost by speed",
    other: "Other",
    standard: "Standard",
    fast: "Fast",
    ultrafast: "Ultrafast",
    premium: "Premium",
    input: "Input",
    cache_read: "Cache read",
    cache_write: "Cache write",
    breakdown: "Breakdown",
    model: "Model",
    day: "Day",
    hour: "Hour",
    cost: "Cost",
    share: "Share",
    tokens: "Tokens",
    total: "Total",
    unpriced: "Unpriced",
    cost_per_million: "Per 1M tokens",
    cache_hit: "Cache hit",
    unpriced_tokens: |count| format!("{count} tokens have no known price."),
    loading: "Reading usage",
    empty: "No usage in this period",
    empty_hint: "Pick a longer period, or check again after working with an agent.",
    empty_hidden_hint: "Some providers are hidden. Show them again from the provider menu.",
    unread: "Couldn't read usage",
    retry: "Try Again",
    retry_hint: "Refresh to read it again.",
    unsupported: "This server can't read usage",
    unsupported_hint: "Update the server to a tern that reads usage, then open Usage again.",
    incompatible: "This server's usage format differs from this app's",
    server_newer_hint: |version| {
        format!("The server answers in usage format {version}. Update tern to read it.")
    },
    server_older_hint: |version| {
        format!("The server answers in usage format {version}. Update the server to read it.")
    },
    offline: "Not connected to a server",
    offline_hint: "Connect to a server to see its usage.",
    showing_last: |reason| format!("Showing the last usage read. {reason}"),
    needs_access: |name| {
        format!("{name}'s usage isn't read until you allow the server to read its local files.")
    },
    allow: "Allow",
    unread_provider: |name| {
        format!("Some of {name}'s history couldn't be read, so its totals may be short.")
    },
    malformed: |count| {
        if count == 1 {
            "1 malformed record was skipped, so the totals may be short.".into()
        } else {
            format!("{count} malformed records were skipped, so the totals may be short.")
        }
    },
    limits: Limits {
        empty: "No agent on this server reports subscription limits.",
        resets_now: "Resets now",
        resets_soon: "Resets momentarily",
        resets_at: |at, wait| format!("{at} (in {wait})"),
        plan: "Plan",
        signed_in: "Signed in",
        left_label: "Left",
        resets: "Resets",
        even_pace: "Even pace",
        even_pace_value: |left| format!("{left}% left by now"),
        runs_out_early: "At this rate it runs out before it resets.",
        restores: "Restores",
        restores_value: |percent| format!("+{percent}% of the pool"),
        cached: "Last reading kept. It may be out of date.",
        banked: |kind, count| match kind {
            Some(kind) => format!("{kind}: {count} left"),
            None if count == 1 => "1 reset credit banked".into(),
            None => format!("{count} reset credits banked"),
        },
        expires_in: |wait| format!("Expires in {wait}"),
        use_credit: "Use",
        using: "Using…",
        using_credit: "Using reset credit…",
        manage_usage: "Manage usage",
        chatgpt_hint: "View usage in ChatGPT with your connected account.",
    },
};

static KO: Text = Text {
    usage: "사용량",
    open_usage: "사용량 열기",
    close_usage: "사용량 닫기",
    refresh_usage: "사용량 새로고침",
    refresh_limits: "사용량 한도 새로고침",
    period_label: |period| match period {
        Period::Day => "지난 24시간",
        Period::Week => "7일",
        Period::Month => "30일",
        Period::Quarter => "90일",
    },
    show_period: |period| match period {
        Period::Day => "지난 24시간 사용량 보기",
        Period::Week => "7일 사용량 보기",
        Period::Month => "30일 사용량 보기",
        Period::Quarter => "90일 사용량 보기",
    },
    metric_label: |metric| match metric {
        Metric::Cost => "비용",
        Metric::Tokens => "토큰",
        Metric::Limits => "한도",
    },
    show_metric: |metric| match metric {
        Metric::Cost => "사용량 비용 보기",
        Metric::Tokens => "사용량 토큰 보기",
        Metric::Limits => "사용량 한도 보기",
    },
    providers_label: |label| match label {
        PickerLabel::All => "모든 에이전트".into(),
        PickerLabel::None => "선택한 에이전트 없음".into(),
        PickerLabel::One(name) => name.clone(),
        PickerLabel::Some(count) => format!("에이전트 {count}개"),
    },
    all_providers: "모든 에이전트",
    servers_label: |label| match label {
        SelectionLabel::All => "모든 서버".into(),
        SelectionLabel::One(name) => name.clone(),
        SelectionLabel::Some(0) => "선택한 서버 없음".into(),
        SelectionLabel::Some(count) => format!("서버 {count}개"),
    },
    all_servers: "모든 서버",
    server_status: |status, providers| match status {
        Status::Ready => "완료".into(),
        Status::Scanning => "읽는 중…".into(),
        Status::Refreshing => "새로 읽는 중…".into(),
        Status::Updating(_) => format!("{} 갱신 중…", providers.join(", ")),
        Status::Connecting => "연결 중…".into(),
        Status::Unavailable => "읽지 못함".into(),
        Status::UpdateRequired => "업데이트 필요".into(),
    },
    no_servers: "연결된 서버가 없어요.",
    partial_totals: "선택한 서버를 아직 읽고 있어서 합계가 일부만 반영됐어요.",
    server_issue: "사용량을 알리지 못한 서버가 있어요",
    server_error: |server, error| format!("{server}: {error}"),
    server_mismatch: |server, behind, version| match behind {
        Behind::Server => format!(
            "{server}: 사용량 형식 {version} 버전이라 합계에서 뺐어요. 서버를 업데이트하면 합계에 들어가요."
        ),
        Behind::Client => format!(
            "{server}: 사용량 형식 {version} 버전이라 합계에서 뺐어요. tern을 업데이트하면 합계에 들어가요."
        ),
    },
    counted_once: |sources| {
        format!("여러 서버가 같은 기록 폴더를 읽어서 한 번만 셌어요: {sources}")
    },
    unselected: "선택한 서버가 없어요",
    unselected_hint: "서버 메뉴에서 사용량을 볼 서버를 선택하세요.",
    servers_unread: "선택한 서버 모두 사용량을 알리지 못했어요",
    server_showing_last: |server, reason| {
        format!("{server}: 마지막으로 읽은 사용량을 보여 주고 있어요. {reason}")
    },
    server_left_out: |server, reason| format!("{server}: 사용량이 합계에서 빠졌어요. {reason}"),
    sessions: |count| format!("세션 {count}개"),
    share_of_tokens: |share| format!("전체 토큰의 {share}"),
    share_of_cost: |share| format!("전체 비용의 {share}"),
    token_count: |count| format!("토큰 {count}"),
    api_estimate: "API 추정치",
    unpriced_note: |share| format!("가격을 알 수 없는 기록 {share}는 API 추정치에서 빠져 있어요."),
    daily_tokens: "일별 처리 토큰",
    hourly_tokens: "시간별 처리 토큰",
    daily_cost: "일별 비용",
    hourly_cost: "시간별 비용",
    totals: "합계",
    processed_tokens: "처리한 토큰",
    cached_input: "캐시된 입력",
    uncached_input: "캐시되지 않은 입력",
    output: "출력",
    cache_savings: "캐시 절감액",
    tokens_by_type: "유형별 토큰",
    cost_by_type: "유형별 비용",
    cost_by_speed: "속도별 비용",
    other: "기타",
    standard: "표준",
    fast: "빠름",
    ultrafast: "초고속",
    premium: "추가 요금",
    input: "입력",
    cache_read: "캐시 읽기",
    cache_write: "캐시 쓰기",
    breakdown: "세부 내역",
    model: "모델",
    day: "날짜",
    hour: "시간",
    cost: "비용",
    share: "비율",
    tokens: "토큰",
    total: "합계",
    unpriced: "가격 없음",
    cost_per_million: "토큰 100만 개당",
    cache_hit: "캐시 적중률",
    unpriced_tokens: |count| format!("토큰 {count}개의 가격을 알 수 없어요."),
    loading: "사용량을 읽는 중",
    empty: "이 기간에는 사용량이 없어요",
    empty_hint: "더 긴 기간을 고르거나 에이전트로 작업한 뒤 다시 확인하세요.",
    empty_hidden_hint: "숨긴 에이전트가 있어요. 에이전트 메뉴에서 다시 표시할 수 있어요.",
    unread: "사용량을 읽지 못했어요",
    retry: "다시 시도",
    retry_hint: "새로고침해서 다시 읽어 보세요.",
    unsupported: "이 서버는 사용량을 읽을 수 없어요",
    unsupported_hint: "사용량을 읽는 tern으로 서버를 업데이트한 뒤 사용량을 다시 여세요.",
    incompatible: "서버의 사용량 형식이 이 앱과 달라요",
    server_newer_hint: |version| {
        format!("이 서버는 사용량 형식 {version} 버전을 써요. tern을 업데이트하면 읽을 수 있어요.")
    },
    server_older_hint: |version| {
        format!("이 서버는 사용량 형식 {version} 버전을 써요. 서버를 업데이트하면 읽을 수 있어요.")
    },
    offline: "서버에 연결되지 않았어요",
    offline_hint: "서버에 연결하면 사용량을 볼 수 있어요.",
    showing_last: |reason| format!("마지막으로 읽은 사용량을 보여 주고 있어요. {reason}"),
    needs_access: |name| {
        format!("서버가 로컬 파일을 읽도록 허용해야 {name} 사용량을 볼 수 있어요.")
    },
    allow: "허용",
    unread_provider: |name| {
        format!("{name} 기록 일부를 읽지 못해서 합계가 실제보다 적을 수 있어요.")
    },
    malformed: |count| {
        format!("형식이 잘못된 기록 {count}개를 건너뛰어서 합계가 실제보다 적을 수 있어요.")
    },
    limits: Limits {
        empty: "이 서버에는 구독 한도를 알리는 에이전트가 없어요.",
        resets_now: "지금 재설정돼요",
        resets_soon: "곧 재설정돼요",
        resets_at: |at, wait| format!("{at} ({wait} 후)"),
        plan: "플랜",
        signed_in: "로그인",
        left_label: "남은 양",
        resets: "재설정",
        even_pace: "고르게 쓰면",
        even_pace_value: |left| format!("지금 {left}% 남음"),
        runs_out_early: "이 속도면 재설정 전에 바닥나요.",
        restores: "돌아오는 양",
        restores_value: |percent| format!("전체의 +{percent}%"),
        cached: "마지막으로 읽은 값이에요. 지금과 다를 수 있어요.",
        banked: |kind, count| match kind {
            Some(kind) => format!("{kind}: {count}개 남음"),
            None => format!("재설정 크레딧 {count}개"),
        },
        expires_in: |wait| format!("{wait} 후 만료"),
        use_credit: "사용",
        using: "사용 중…",
        using_credit: "재설정 크레딧을 쓰는 중…",
        manage_usage: "사용량 관리",
        chatgpt_hint: "연결한 계정으로 ChatGPT에서 사용량을 볼 수 있어요.",
    },
};
