use gpui_kit::App;
use tern_ui::text::pick;
use tern_ui::theme::custom::Error as PaletteError;

use super::{Error, editor::Group};
use crate::library;

/// The Color themes section's text, in English and Korean.
pub struct Text {
    pub title: &'static str,
    pub help: &'static str,
    pub keywords: &'static str,
    pub light: &'static str,
    pub dark: &'static str,
    pub new: &'static str,
    pub import: &'static str,
    pub built_in: &'static str,
    pub selected: &'static str,
    pub use_theme: &'static str,
    pub use_both: &'static str,
    pub use_light: &'static str,
    pub use_dark: &'static str,
    pub edit: &'static str,
    pub delete: &'static str,
    pub delete_help: &'static str,
    pub cancel: &'static str,
    pub save: &'static str,
    pub edit_title: &'static str,
    pub preview: &'static str,
    pub name: &'static str,
    pub add_light: &'static str,
    pub add_dark: &'static str,
    pub css_help: &'static str,
    pub css_example: &'static str,
    pub code_sample: &'static str,
    pub reset: &'static str,
    pub import_help: &'static str,
    pub choose_file: &'static str,
    pub json: &'static str,
    pub import_preview: &'static str,
}

/// The section's text in the language the window shows.
pub fn text(cx: &App) -> &'static Text {
    pick(cx, &EN, &KO)
}

/// The texts in English and in Korean, for the settings page's tests.
#[cfg(any(test, feature = "testing"))]
pub fn every_language() -> [&'static Text; 2] {
    [&EN, &KO]
}

const EN: Text = Text {
    title: "Color themes",
    help: "Choose a theme for light and dark, or a different one for each, or create your own.",
    keywords: "custom themes import palette CSS VS Code colors",
    light: "Light",
    dark: "Dark",
    new: "New theme",
    import: "Import theme",
    built_in: "Built in",
    selected: "Selected",
    use_theme: "Use theme",
    use_both: "Use for light and dark",
    use_light: "Use for light",
    use_dark: "Use for dark",
    edit: "Edit",
    delete: "Delete",
    delete_help: "If this theme is selected, the affected appearance will return to its built-in theme.",
    cancel: "Cancel",
    save: "Save theme",
    edit_title: "Theme editor",
    preview: "Live preview",
    name: "Theme name",
    add_light: "Add light palette",
    add_dark: "Add dark palette",
    css_help: "Set color variables that start with ui-, surface-, editor-, syntax- or terminal- to hexadecimal or OKLCH values. Changes preview as you type.",
    css_example: "--ui-background: #f4f4f5;\n--syntax-keyword: #b12251;",
    code_sample: "Syntax color sample",
    reset: "Reset color",
    import_help: "Choose a theme file or paste JSON from tern or VS Code, then preview it before saving.",
    choose_file: "Choose JSON file",
    json: "Theme JSON",
    import_preview: "Preview theme",
};

const KO: Text = Text {
    title: "색상 테마",
    help: "라이트와 다크 모드에 같은 테마나 각각 다른 테마를 고르거나 직접 만들 수 있어요.",
    keywords: "사용자 지정 테마 가져오기 팔레트 CSS VS Code 색상",
    light: "라이트",
    dark: "다크",
    new: "새 테마",
    import: "테마 가져오기",
    built_in: "기본 제공",
    selected: "선택됨",
    use_theme: "사용",
    use_both: "라이트와 다크 모드에 사용",
    use_light: "라이트 모드에 사용",
    use_dark: "다크 모드에 사용",
    edit: "편집",
    delete: "삭제",
    delete_help: "사용 중인 테마를 삭제하면 해당 모드에 기본 테마가 적용돼요.",
    cancel: "취소",
    save: "테마 저장",
    edit_title: "테마 편집",
    preview: "실시간 미리보기",
    name: "테마 이름",
    add_light: "라이트 팔레트 추가",
    add_dark: "다크 팔레트 추가",
    css_help: "ui-, surface-, editor-, syntax-, terminal-로 시작하는 색상 변수를 16진수나 OKLCH 값으로 설정하세요. 입력하는 동안 미리 볼 수 있어요.",
    css_example: "--ui-background: #f4f4f5;\n--syntax-keyword: #b12251;",
    code_sample: "구문 강조 색상 예시",
    reset: "색상 초기화",
    import_help: "tern 또는 VS Code 테마 파일을 선택하거나 JSON을 붙여넣으세요. 저장하기 전에 확인할 수 있어요.",
    choose_file: "JSON 파일 선택",
    json: "테마 JSON",
    import_preview: "테마 미리보기",
};

pub(super) fn group(group: Group, cx: &App) -> &'static str {
    let (en, ko) = match group {
        Group::Essentials => ("Essentials", "기본"),
        Group::Interface => ("Interface", "인터페이스"),
        Group::Chat => ("Chat", "채팅"),
        Group::Terminal => ("Terminal", "터미널"),
        Group::Code => ("Editor", "편집기"),
        Group::Syntax => ("Syntax", "구문 강조"),
    };
    pick(cx, en, ko)
}

pub(super) fn role(token: &str, cx: &App) -> String {
    let (en, ko) = match token {
        "ui.background" => ("Background", "배경"),
        "ui.foreground" => ("Text", "글자"),
        "ui.primary.background" => ("Primary button", "주 버튼"),
        "ui.primary.foreground" => ("Primary button text", "주 버튼 글자"),
        "ui.muted.foreground" => ("Muted text", "보조 글자"),
        "ui.sidebar.background" => ("Sidebar", "사이드바"),
        "ui.sidebar.foreground" => ("Sidebar text", "사이드바 글자"),
        "ui.border" => ("Border", "테두리"),
        "ui.link" => ("Link", "링크"),
        "surface.message" => ("Your message", "내 메시지"),
        key => return key.to_owned(),
    };
    pick(cx, en, ko).to_owned()
}

pub(super) fn palette_error(error: &PaletteError, cx: &App) -> String {
    let (en, ko) = match error {
        PaletteError::TooLarge => (
            "Theme files can be up to 256 KiB.",
            "테마 파일 크기는 256 KiB 이하여야 해요.",
        ),
        PaletteError::Json => (
            "Enter a valid UTF-8 JSON theme.",
            "올바른 UTF-8 JSON 테마를 입력하세요.",
        ),
        PaletteError::Version => (
            "This theme format version is unsupported. Use version 1 or 2.",
            "지원하지 않는 테마 형식 버전이에요. 버전 1이나 2를 사용하세요.",
        ),
        PaletteError::Name => (
            "Enter a theme name of up to 48 characters.",
            "테마 이름을 48자 이내로 입력하세요.",
        ),
        PaletteError::Mode => (
            "Use light or dark as the appearance and give each variant a different appearance.",
            "모드는 light 또는 dark를 사용하고, 각 팔레트에는 다른 모드를 지정하세요.",
        ),
        PaletteError::Colors => (
            "Add a colors object with at least one supported color role.",
            "colors 객체에 지원하는 색상 항목을 하나 이상 추가하세요.",
        ),
        PaletteError::Role(role) => {
            return if tern_ui::text::locale(cx) == tern_l10n::Locale::Korean {
                format!("지원하지 않는 색상 항목 {role:?}을 확인하세요.")
            } else {
                format!("Check the unsupported color role {role:?}.")
            };
        }
        PaletteError::Color(role) => {
            let (en, ko) = if role.starts_with("terminal.") {
                (
                    "Enter an opaque color such as #7688a1 for",
                    "다음 항목에 #7688a1처럼 불투명한 색을 입력하세요",
                )
            } else {
                (
                    "Enter a color such as #7688a1 for",
                    "다음 항목에 #7688a1처럼 색을 입력하세요",
                )
            };
            return format!("{} {role:?}.", pick(cx, en, ko));
        }
        PaletteError::Css => (
            "Use only color variable declarations, optionally inside :root.",
            "색상 변수 선언만 사용할 수 있어요. :root 안에도 넣을 수 있어요.",
        ),
        PaletteError::VsCodeBackground => (
            "Choose a VS Code theme with a solid editor.background color in this file.",
            "파일에 불투명한 editor.background 색상이 있는 VS Code 테마를 선택하세요.",
        ),
    };
    pick(cx, en, ko).to_owned()
}

pub(super) fn error(error: &Error, cx: &App) -> String {
    let (en, ko) = match error {
        Error::Palette(error) => return palette_error(error, cx),
        Error::Library(library::Error::Duplicate) => (
            "That theme name is already in use. Pick another name.",
            "이미 사용하는 테마 이름이에요. 다른 이름을 입력하세요.",
        ),
        Error::Library(library::Error::Reserved) => (
            "That is the built-in theme’s name. Pick another name.",
            "기본 테마의 이름이에요. 다른 이름을 입력하세요.",
        ),
        Error::Library(library::Error::Changed) => (
            "This theme changed in another window. Reopen the editor and try again.",
            "다른 창에서 테마가 변경됐어요. 편집기를 다시 열어 주세요.",
        ),
        Error::Library(library::Error::Write(error)) => {
            let kind = error.kind();
            let label = pick(
                cx,
                "Couldn’t write Settings. Check that the settings folder is writable and try again.",
                "설정을 저장할 수 없어요. 설정 폴더에 쓸 수 있는지 확인한 뒤 다시 시도하세요.",
            );
            return format!("{label} ({kind})");
        }
        Error::Read => (
            "Couldn’t read that file. Choose a readable theme JSON file.",
            "파일을 읽을 수 없어요. 읽을 수 있는 테마 JSON 파일을 선택하세요.",
        ),
        Error::EditingElsewhere => (
            "Finish editing the theme in the other window first.",
            "다른 창에서 테마 편집을 먼저 마쳐 주세요.",
        ),
    };
    pick(cx, en, ko).to_owned()
}
