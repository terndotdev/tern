//! What the benchmark's conversations say, and how often each query of the find
//! bar occurs in it. Each text holds its turn's number, so no two are the same.

use tern_conversation::find::Place;

/// A file name as a Mac's file system gives it, its Hangul in parts, and as it
/// is typed.
const DECOMPOSED: &str = "\u{1109}\u{1165}\u{11af}\u{1100}\u{1168}.pdf";
const COMPOSED: &str = "설계.pdf";

/// What the user asks in the turn at `index`, three lines of plain text.
pub fn question(index: usize) -> String {
    format!(
        "Please look at thread {index} again.\n\
         \n\
         스레드 {index}의 스크롤 위치가 자꾸 바뀝니다.\n\
         Which rows move, and why?"
    )
}

/// What the agent answers in the turn at `index`: a heading, formatted text in
/// two languages, a nested list, a table, code and an image.
pub fn answer(index: usize) -> String {
    with_link(index, COMPOSED, COMPOSED)
}

/// [`answer`] with a link whose label is spelled in decomposed Hangul, and what
/// it shows once the label is composed. The link's target stays as it was.
pub fn decomposed_answer(index: usize) -> (String, String) {
    (
        with_link(index, DECOMPOSED, DECOMPOSED),
        with_link(index, COMPOSED, DECOMPOSED),
    )
}

fn with_link(index: usize, label: &str, target: &str) -> String {
    let (file, shows) = image(index);
    format!(
        "## Step {index}: keep the thread list steady\n\
         \n\
         The list now reads **only the rows that changed**, so thread {index} keeps its place. \
         [{label}](/work/{target}) has the *whole* reason.\n\
         \n\
         **스크롤 위치**는 `thread_{index}`를 열 때 한 번만 계산합니다.\n\
         \n\
         - Read `crates/core/src/shell.rs` first\n\
         - Skip rows older than {index} minutes\n\
         \x20 - Café와 👩‍💻도 그대로 둡니다\n\
         \n\
         | File | Before | After |\n\
         | --- | ---: | ---: |\n\
         | `shell.rs` | {index} ms | **1 ms** |\n\
         | `스레드.rs` | 12 ms | 3 ms |\n\
         \n\
         ```rust\n\
         fn apply_{index}(rows: &mut Vec<Row>) {{\n\
         \x20   // 바뀐 행만 남깁니다.\n\
         \x20   rows.retain(|row| row.is_visible());\n\
         }}\n\
         ```\n\
         \n\
         ![{shows}]({file})"
    )
}

/// The file of the image in the answer at `index`, and what it shows.
pub fn image(index: usize) -> (String, String) {
    (
        format!("/work/shots/{index}.png"),
        format!("Screenshot {index}"),
    )
}

/// [`answer`] as it reads without its markup.
pub fn plain_answer(index: usize) -> String {
    format!(
        "Step {index}: keep the thread list steady\n\
         \n\
         The list now reads only the rows that changed, so thread {index} keeps its place. \
         {COMPOSED} has the whole reason.\n\
         \n\
         스크롤 위치는 thread_{index}를 열 때 한 번만 계산합니다.\n\
         \n\
         - Read crates/core/src/shell.rs first\n\
         - Skip rows older than {index} minutes\n\
         \x20 - Café와 👩‍💻도 그대로 둡니다\n\
         \n\
         File\tBefore\tAfter\n\
         shell.rs\t{index} ms\t1 ms\n\
         스레드.rs\t12 ms\t3 ms\n\
         \n\
         fn apply_{index}(rows: &mut Vec<Row>) {{\n\
         \x20   // 바뀐 행만 남깁니다.\n\
         \x20   rows.retain(|row| row.is_visible());\n\
         }}\n\
         \n\
         Screenshot {index}"
    )
}

/// The runs of text find reads a [`question`] as: its lines.
pub fn question_segments(index: usize) -> Vec<String> {
    let question = question(index);
    let lines = question.lines().filter(|line| !line.is_empty());
    lines.map(str::to_owned).collect()
}

/// The runs of text find reads an [`answer`] as: a block, a list item or a
/// table's cell each. The image is none.
pub fn answer_segments(index: usize) -> Vec<String> {
    vec![
        format!("Step {index}: keep the thread list steady"),
        format!(
            "The list now reads only the rows that changed, so thread {index} keeps its place. \
             {COMPOSED} has the whole reason."
        ),
        format!("스크롤 위치는 thread_{index}를 열 때 한 번만 계산합니다."),
        "Read crates/core/src/shell.rs first".to_owned(),
        format!("Skip rows older than {index} minutes"),
        "Café와 👩‍💻도 그대로 둡니다".to_owned(),
        "File".to_owned(),
        "Before".to_owned(),
        "After".to_owned(),
        "shell.rs".to_owned(),
        format!("{index} ms"),
        "1 ms".to_owned(),
        "스레드.rs".to_owned(),
        "12 ms".to_owned(),
        "3 ms".to_owned(),
        format!(
            "fn apply_{index}(rows: &mut Vec<Row>) {{\n\
             \x20   // 바뀐 행만 남깁니다.\n\
             \x20   rows.retain(|row| row.is_visible());\n\
             }}"
        ),
    ]
}

/// Something typed into the find bar.
pub struct Query {
    pub text: &'static str,
    /// How often it occurs in a [`question`].
    pub in_question: usize,
    /// How often it occurs in an [`answer`], outside its code block and in it.
    pub in_answer: usize,
    pub in_code: usize,
}

impl Query {
    /// Whether an occurrence in an answer is drawn in the code block.
    pub fn is_code(place: Place) -> bool {
        matches!(place, Place::Code(_))
    }
}

pub const QUERIES: [Query; 5] = [
    // English, in another case than most of the text.
    Query {
        text: "ROWS",
        in_question: 1,
        in_answer: 2,
        in_code: 2,
    },
    Query {
        text: "스크롤 위치",
        in_question: 1,
        in_answer: 1,
        in_code: 0,
    },
    // An accent, Hangul and an emoji joined of two, in another case.
    Query {
        text: "café와 👩‍💻도",
        in_question: 0,
        in_answer: 1,
        in_code: 0,
    },
    Query {
        text: "rows.retain(|row| row.is_visible())",
        in_question: 0,
        in_answer: 0,
        in_code: 1,
    },
    Query {
        text: "nothing says this 어디에도",
        in_question: 0,
        in_answer: 0,
        in_code: 0,
    },
];
