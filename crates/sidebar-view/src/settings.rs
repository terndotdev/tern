//! The Sidebar settings section's rows: whether the threads at work show
//! first, how projects group and sort, which line of a thread's card shows
//! each of its items, and putting them back. After how many days without
//! activity a thread settles is the server's setting, and has a row of its own.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::limits::SETTLE_AFTER_DAYS;
use tern_sidebar::row_layout::{Item as RowItem, Line};
use tern_sidebar::settings::{Grouping, ProjectSort, ThreadSort};
use tern_ui::look;
use tern_ui::number_setting::{NumberSetting, Save};

use crate::prefs;
use crate::text::{Text, t};

/// One setting of the section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    WorkingShelf,
    Grouping,
    ProjectOrder,
    ThreadOrder,
    /// Which line of a thread card shows this item.
    Row(RowItem),
    /// Puts the thread card's items back as they were.
    RowReset,
}

impl Item {
    /// The section's settings, in the order it lists them.
    pub fn all() -> impl Iterator<Item = Item> {
        [
            Item::WorkingShelf,
            Item::Grouping,
            Item::ProjectOrder,
            Item::ThreadOrder,
        ]
        .into_iter()
        .chain(RowItem::PLACEABLE.map(Item::Row))
        .chain([Item::RowReset])
    }

    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Item::WorkingShelf => [
                t.setting_working_shelf,
                t.setting_working_shelf_help,
                t.setting_working_shelf_keywords,
            ],
            Item::Grouping => [
                t.setting_grouping,
                t.setting_grouping_help,
                t.setting_grouping_keywords,
            ],
            Item::ProjectOrder => [
                t.setting_project_order,
                t.setting_project_order_help,
                t.setting_project_order_keywords,
            ],
            Item::ThreadOrder => [
                t.setting_thread_order,
                t.setting_thread_order_help,
                t.setting_thread_order_keywords,
            ],
            Item::Row(item) => [
                row_item_label(item, t),
                t.setting_row_item_help,
                t.setting_row_item_keywords,
            ],
            Item::RowReset => [
                t.setting_row_reset,
                t.setting_row_reset_help,
                t.setting_row_item_keywords,
            ],
        }
    }
}

/// `item`'s row, over the settings in [`prefs`].
pub fn row(item: Item, cx: &App) -> AnyElement {
    let t = t(cx);
    let sidebar = &prefs::get(cx).sidebar;
    let [label, help, _] = item.texts(cx);
    let control = match item {
        Item::WorkingShelf => Switch::new("working-shelf")
            .checked(sidebar.working_shelf)
            .on_change(|on, _, cx| {
                let on = *on;
                prefs::update_sidebar(cx, |sidebar| sidebar.working_shelf = on)
            })
            .into_any_element(),
        Item::Grouping => look::picker(
            "grouping",
            Grouping::ALL
                .map(|mode| (mode, grouping_label(mode, t).into()))
                .to_vec(),
            sidebar.grouping,
            |mode, cx| prefs::update_sidebar(cx, |sidebar| sidebar.grouping = mode),
        ),
        Item::ProjectOrder => look::picker(
            "project-order",
            ProjectSort::ALL
                .map(|sort| {
                    let label = match sort {
                        ProjectSort::UpdatedAt => t.order_last_message,
                        ProjectSort::CreatedAt => t.order_created,
                    };
                    (sort, label.into())
                })
                .to_vec(),
            sidebar.project_sort,
            |sort, cx| prefs::update_sidebar(cx, |sidebar| sidebar.project_sort = sort),
        ),
        Item::ThreadOrder => look::picker(
            "thread-order",
            ThreadSort::ALL
                .map(|sort| {
                    let label = match sort {
                        ThreadSort::UpdatedAt => t.order_last_message,
                        ThreadSort::CreatedAt => t.order_created,
                    };
                    (Some(sort), label.into())
                })
                .into_iter()
                .chain([(None, t.order_manual.into())])
                .collect(),
            (!sidebar.manual_thread_order).then_some(sidebar.thread_sort),
            |sort, cx| {
                prefs::update_sidebar(cx, |sidebar| {
                    sidebar.manual_thread_order = sort.is_none();
                    if let Some(sort) = sort {
                        sidebar.thread_sort = sort;
                    }
                })
            },
        ),
        Item::Row(item) => {
            let lines = Line::ALL
                .into_iter()
                // Every card needs its title.
                .filter(|line| !(item == RowItem::Title && *line == Line::Hidden))
                .map(|line| (line, line_label(line, t).into()))
                .collect();
            let current = sidebar.row_layout.line_of(item);
            let id = SharedString::from(format!("row-item-{item:?}"));
            line_picker(id, lines, current, item)
        }
        Item::RowReset => Button::new("row-reset")
            .outline()
            .small()
            .label(t.row_reset)
            .disabled(sidebar.row_layout == Default::default())
            .on_click(|_, _, cx| prefs::update_sidebar(cx, |sidebar| sidebar.row_layout.reset()))
            .into_any_element(),
    };
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}

/// The label of [`settle_row`], what it does, and words it is also found by.
pub fn settle_texts(cx: &App) -> [&'static str; 3] {
    t(cx).setting_settle_after
}

/// After how many `days` without activity threads settle, `None` for never, on
/// the server that `id` names.
pub fn settle_row(id: ElementId, days: Option<u32>, save: Save, cx: &App) -> AnyElement {
    let [label, help, _] = settle_texts(cx);
    NumberSetting {
        id,
        label,
        help,
        value: days,
        range: SETTLE_AFTER_DAYS.range,
        default: SETTLE_AFTER_DAYS.default,
        step: 1,
        unit: Some(t(cx).days),
        can_be_off: true,
        save,
    }
    .into_any_element()
}

/// What settings call a row layout's item.
fn row_item_label(item: RowItem, t: &Text) -> &'static str {
    match item {
        RowItem::Title => t.row_item_title,
        RowItem::ProjectIcon => t.row_item_project_icon,
        RowItem::ProjectName => t.row_item_project_name,
        RowItem::Environment => t.row_item_environment,
        RowItem::Branch => t.row_item_branch,
        RowItem::PullRequest => t.row_item_pull_request,
        RowItem::Agents => t.row_item_provider,
        RowItem::Time => t.row_item_time,
        RowItem::Spacer => "",
    }
}

fn line_label(line: Line, t: &Text) -> &'static str {
    match line {
        Line::Top => t.row_line_top,
        Line::Middle => t.row_line_middle,
        Line::Bottom => t.row_line_bottom,
        Line::Hidden => t.row_line_hidden,
    }
}

/// What the settings and the project menu call a grouping.
pub fn grouping_label(mode: Grouping, t: &Text) -> &'static str {
    match mode {
        Grouping::Repository => t.grouping_repository,
        Grouping::RepositoryPath => t.grouping_repository_path,
        Grouping::Separate => t.grouping_separate,
    }
}

/// A dropdown of the lines a row layout's `item` can go on.
fn line_picker(
    id: SharedString,
    options: Vec<(Line, SharedString)>,
    current: Line,
    item: RowItem,
) -> AnyElement {
    let label = options
        .iter()
        .find(|(value, _)| *value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (line, label)| {
                let line = *line;
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(line == current)
                        .on_click(move |_, _, cx| {
                            prefs::update_sidebar(cx, |sidebar| {
                                sidebar.row_layout.move_item(item, line)
                            })
                        }),
                )
            })
        })
        .into_any_element()
}
