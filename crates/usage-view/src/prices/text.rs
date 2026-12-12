use gpui_kit::App;
use tern_l10n::Locale;
use tern_usage::price_form::{RateError, RateField};
use tern_usage::price_table::RowError;

pub(super) struct Text {
    pub menu: &'static str,
    pub servers: &'static str,
    pub set_price: &'static str,
    pub title: &'static str,
    pub apply_to: &'static str,
    pub choose_server: &'static str,
    pub model: &'static str,
    pub map_to: &'static str,
    rates: [&'static str; 4],
    pub optional: &'static str,
    pub input_rate: &'static str,
    pub counted_as: fn(&str) -> String,
    pub add: &'static str,
    pub remove: &'static str,
    pub reset: &'static str,
    pub undo_reset: &'static str,
    pub automatic_after_save: &'static str,
    pub empty: &'static str,
    pub hint: &'static str,
    pub no_servers: &'static str,
    pub disconnected: &'static str,
    pub loading: &'static str,
    pub read_failed: &'static str,
    pub save_failed: &'static str,
    pub save_unconfirmed: &'static str,
    pub saved: &'static str,
    pub discard: &'static str,
    pub close: &'static str,
    pub save: &'static str,
    model_required: &'static str,
    duplicate: &'static str,
    required: fn(&str) -> String,
    invalid: fn(&str) -> String,
    cycle: &'static str,
}

impl Text {
    pub fn rate(&self, field: RateField) -> &'static str {
        self.rates[field as usize]
    }

    pub fn error(&self, error: RowError) -> String {
        match error {
            RowError::ModelRequired => self.model_required.to_owned(),
            RowError::DuplicateModel => self.duplicate.to_owned(),
            RowError::Rate(RateError::Required(field)) => (self.required)(self.rate(field)),
            RowError::Rate(RateError::Invalid(field)) => (self.invalid)(self.rate(field)),
            RowError::MappingCycle => self.cycle.to_owned(),
        }
    }
}

pub(super) fn t(cx: &App) -> &'static Text {
    match tern_ui::text::locale(cx) {
        Locale::English => &EN,
        Locale::Korean => &KO,
    }
}

static EN: Text = Text {
    menu: "Model prices",
    servers: "Servers",
    set_price: "Set price",
    title: "Custom model prices",
    apply_to: "Apply to",
    choose_server: "Choose a server",
    model: "Model ID",
    map_to: "Map to",
    rates: ["Input", "Output", "Cache read", "Cache write"],
    optional: "Optional",
    input_rate: "Input rate",
    counted_as: |model| format!("Counted as {model}"),
    add: "Add model",
    remove: "Remove row",
    reset: "Reset to automatic",
    undo_reset: "Undo reset",
    automatic_after_save: "Automatic pricing after saving",
    empty: "No custom prices or mappings. Add a row to set one.",
    hint: "Prices are in USD per million tokens. Blank cache rates use the input rate. Enter 0 for free tokens.",
    no_servers: "Connect to a server that supports custom model prices to edit them.",
    disconnected: "The selected server disconnected. Discard changes to choose a server again.",
    loading: "Reading model prices…",
    read_failed: "Could not read model prices. Choose the server again to retry.",
    save_failed: "The server rejected the changes. Check the prices and mappings and try again.",
    save_unconfirmed: "Could not confirm the save. Read the server’s prices again to check which changes were saved.",
    saved: "Saved to the selected server.",
    discard: "Discard changes",
    close: "Close",
    save: "Save changes",
    model_required: "Enter a model ID.",
    duplicate: "Enter a model ID that isn’t already in the table.",
    required: |field| format!("Enter a price for {field}."),
    invalid: |field| format!("{field} must be a non-negative number."),
    cycle: "Model mappings cannot form a cycle.",
};

static KO: Text = Text {
    menu: "모델 가격",
    servers: "서버",
    set_price: "가격 설정",
    title: "사용자 지정 모델 가격",
    apply_to: "적용할 서버",
    choose_server: "서버 선택",
    model: "모델 ID",
    map_to: "연결할 모델",
    rates: ["입력", "출력", "캐시 읽기", "캐시 쓰기"],
    optional: "선택 사항",
    input_rate: "입력 가격",
    counted_as: |model| format!("{model} 모델의 사용량으로 집계돼요"),
    add: "모델 추가",
    remove: "행 삭제",
    reset: "자동 가격으로 되돌리기",
    undo_reset: "되돌리기 취소",
    automatic_after_save: "저장하면 자동 가격이 적용돼요",
    empty: "지정한 가격이나 모델 연결이 없어요. 행을 추가해 설정할 수 있어요.",
    hint: "가격은 토큰 100만 개당 미국 달러예요. 캐시 가격을 비우면 입력 가격이 적용돼요. 무료라면 0을 입력하세요.",
    no_servers: "모델 가격을 설정하려면 이 기능을 지원하는 서버에 연결하세요.",
    disconnected: "선택한 서버와 연결이 끊겼어요. 서버를 다시 선택하려면 변경 사항을 버리세요.",
    loading: "모델 가격을 읽는 중…",
    read_failed: "모델 가격을 읽지 못했어요. 서버를 다시 선택해 보세요.",
    save_failed: "서버에서 변경 사항을 거부했어요. 가격과 모델 연결을 확인하고 다시 시도하세요.",
    save_unconfirmed: "저장 결과를 확인하지 못했어요. 서버의 모델 가격을 다시 열어 저장된 값을 확인하세요.",
    saved: "선택한 서버에 저장했어요.",
    discard: "변경 사항 버리기",
    close: "닫기",
    save: "변경 사항 저장",
    model_required: "모델 ID를 입력하세요.",
    duplicate: "표에 없는 모델 ID를 입력하세요.",
    required: |field| format!("{field} 가격을 입력하세요."),
    invalid: |field| format!("{field} 가격에 0 이상의 숫자를 입력하세요."),
    cycle: "모델을 연결하면 다시 같은 모델로 돌아와요.",
};
