//! How the user set up the sidebar, kept with tern's other settings.
//!
//! Shared settings follow the names in `upstream/packages/contracts/src/settings.ts`.
//! Manual thread orders are local to tern.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use tern_core::paths::key as folder_key;

use super::groups::key_of_folder;
use super::row_layout::{Item, Line, RowLayout};
use super::thread_order::ThreadOrders;

/// Which projects share a group in the sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grouping {
    /// Every checkout of one repository, wherever it is.
    #[default]
    Repository,
    /// As [`Grouping::Repository`], but a project in a folder below the
    /// repository's root keeps a group of its own.
    RepositoryPath,
    /// Each project on its own.
    Separate,
}

impl Grouping {
    pub const ALL: [Grouping; 3] = [
        Grouping::Repository,
        Grouping::RepositoryPath,
        Grouping::Separate,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Grouping::Repository => "repository",
            Grouping::RepositoryPath => "repository_path",
            Grouping::Separate => "separate",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }
}

/// The order of the project groups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProjectSort {
    /// The group whose threads the user wrote in last comes first.
    #[default]
    UpdatedAt,
    /// The group with the newest thread comes first.
    CreatedAt,
}

impl ProjectSort {
    pub const ALL: [ProjectSort; 2] = [ProjectSort::UpdatedAt, ProjectSort::CreatedAt];

    pub fn key(self) -> &'static str {
        match self {
            ProjectSort::UpdatedAt => "updated_at",
            ProjectSort::CreatedAt => "created_at",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sort| sort.key() == key)
    }
}

/// The order of the threads in a group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThreadSort {
    /// The thread the user wrote in last comes first.
    #[default]
    UpdatedAt,
    /// The newest thread comes first.
    CreatedAt,
}

impl ThreadSort {
    pub const ALL: [ThreadSort; 2] = [ThreadSort::UpdatedAt, ThreadSort::CreatedAt];

    pub fn key(self) -> &'static str {
        match self {
            ThreadSort::UpdatedAt => "updated_at",
            ThreadSort::CreatedAt => "created_at",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sort| sort.key() == key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarSettings {
    /// Which line of a thread row shows what.
    pub row_layout: RowLayout,
    /// Whether the threads at work leave their groups for cards at the top.
    pub working_shelf: bool,
    pub grouping: Grouping,
    /// Groupings set for one project, by its folder, in place of
    /// [`SidebarSettings::grouping`].
    pub grouping_overrides: BTreeMap<String, Grouping>,
    pub project_sort: ProjectSort,
    /// Automatic order, also used in groups the user has not arranged.
    pub thread_sort: ThreadSort,
    pub manual_thread_order: bool,
    pub thread_orders: ThreadOrders,
}

impl Default for SidebarSettings {
    fn default() -> Self {
        Self {
            row_layout: RowLayout::default(),
            working_shelf: true,
            grouping: Grouping::default(),
            grouping_overrides: BTreeMap::new(),
            project_sort: ProjectSort::default(),
            thread_sort: ThreadSort::default(),
            manual_thread_order: false,
            thread_orders: ThreadOrders::default(),
        }
    }
}

impl SidebarSettings {
    /// Whether a thread's card shows its branch.
    pub fn shows_branches(&self) -> bool {
        self.row_layout.line_of(Item::Branch) != Line::Hidden
    }

    /// The settings `object` holds. A field that is missing, or holds a
    /// value tern does not know, takes its default.
    pub fn read(object: &Map<String, Value>) -> Self {
        let key = |name: &str| object.get(name).and_then(Value::as_str);
        let defaults = Self::default();
        Self {
            row_layout: object
                .get("sidebarRowLayout")
                .and_then(Value::as_object)
                .map_or_else(RowLayout::default, RowLayout::read),
            working_shelf: object
                .get("sidebarWorkingShelfEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.working_shelf),
            grouping: key("sidebarProjectGroupingMode")
                .and_then(Grouping::from_key)
                .unwrap_or_default(),
            grouping_overrides: object
                .get("sidebarProjectGroupingOverrides")
                .and_then(Value::as_object)
                .map(|overrides| {
                    overrides
                        .iter()
                        .filter(|(folder, _)| !folder.trim().is_empty())
                        .filter_map(|(folder, mode)| {
                            Some((folder.clone(), Grouping::from_key(mode.as_str()?)?))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            project_sort: key("sidebarProjectSortOrder")
                .and_then(ProjectSort::from_key)
                .unwrap_or_default(),
            manual_thread_order: object
                .get("sidebarManualThreadOrder")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            thread_orders: ThreadOrders::read(object.get("sidebarThreadOrders")),
            thread_sort: key("sidebarThreadSortOrder")
                .and_then(ThreadSort::from_key)
                .unwrap_or_default(),
        }
    }

    /// Writes the settings into `object`, leaving its other fields alone.
    pub fn write(&self, object: &mut Map<String, Value>) {
        let overrides: Map<String, Value> = self
            .grouping_overrides
            .iter()
            .map(|(folder, mode)| (folder.clone(), json!(mode.key())))
            .collect();
        let fields = [
            ("sidebarRowLayout", self.row_layout.stored()),
            ("sidebarWorkingShelfEnabled", json!(self.working_shelf)),
            ("sidebarProjectGroupingMode", json!(self.grouping.key())),
            ("sidebarProjectGroupingOverrides", Value::Object(overrides)),
            ("sidebarProjectSortOrder", json!(self.project_sort.key())),
            ("sidebarManualThreadOrder", json!(self.manual_thread_order)),
            ("sidebarThreadOrders", self.thread_orders.stored()),
            ("sidebarThreadSortOrder", json!(self.thread_sort.key())),
        ];
        for (name, value) in fields {
            object.insert(name.to_owned(), value);
        }
    }

    /// The grouping that applies to the project in `folder`.
    pub fn grouping_for(&self, folder: &str) -> Grouping {
        self.grouping_overrides
            .get(&folder_key(folder))
            .copied()
            .unwrap_or(self.grouping)
    }

    /// Takes along what is kept of the project of the server at `origin` by its
    /// folder, which moved from `from` to `to`: a grouping of its own and the
    /// order of its threads. Says whether anything was.
    pub fn move_folder(&mut self, origin: &str, from: &str, to: &str) -> bool {
        let grouping = self.grouping_overrides.remove(&folder_key(from));
        if let Some(grouping) = grouping {
            self.grouping_overrides.insert(folder_key(to), grouping);
        }
        let (from, to) = (key_of_folder(from), key_of_folder(to));
        self.thread_orders.move_group(origin, &from, to) || grouping.is_some()
    }

    /// Sets the grouping of the project in `folder`, or lets it follow the
    /// global one again with `None`.
    pub fn set_grouping_for(&mut self, folder: &str, grouping: Option<Grouping>) {
        let key = folder_key(folder);
        match grouping {
            Some(grouping) => {
                self.grouping_overrides.insert(key, grouping);
            }
            None => {
                self.grouping_overrides.remove(&key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(text: &str) -> Map<String, Value> {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_moved_project_keeps_its_own_grouping_and_the_order_of_its_threads() {
        let mut settings = SidebarSettings::read(&object(
            r#"{
                "sidebarManualThreadOrder": true,
                "sidebarProjectGroupingOverrides": { "/old": "separate", "/older": "separate" },
                "sidebarThreadOrders": {
                    "here": { "folder:/old": ["b", "a"], "folder:/older": ["c"] },
                    "there": { "folder:/old": ["d"] }
                }
            }"#,
        ));
        assert!(settings.move_folder("here", "/old/", "/new"));
        assert_eq!(settings.grouping_for("/new"), Grouping::Separate);
        let kept: Vec<&String> = settings.grouping_overrides.keys().collect();
        assert_eq!(kept, ["/new", "/older"]);
        let order = |origin: &str, group: &str| {
            let order = settings.orders()?.get(origin, group)?;
            Some(order.iter().map(|id| id.0.clone()).collect::<Vec<_>>())
        };
        let ids = |ids: &[&str]| Some(ids.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(order("here", "folder:/new"), ids(&["b", "a"]));
        assert_eq!(order("here", "folder:/old"), None);
        assert_eq!(order("here", "folder:/older"), ids(&["c"]));
        // Another server's project may be in a folder of the same name.
        assert_eq!(order("there", "folder:/old"), ids(&["d"]));
        assert!(!settings.move_folder("here", "/old", "/new"));
    }

    #[test]
    fn unknown_values_take_their_defaults() {
        let settings = SidebarSettings::read(&object(
            r#"{"sidebarWorkingShelfEnabled": "no", "sidebarProjectGroupingMode": "folder",
                "sidebarProjectSortOrder": "manual", "sidebarThreadSortOrder": 3,
                "sidebarProjectGroupingOverrides": {"/a": "nope", " ": "separate"}}"#,
        ));
        assert_eq!(settings, SidebarSettings::default());
    }

    #[test]
    fn a_project_override_outranks_the_global_grouping() {
        let mut settings = SidebarSettings::default();
        settings.set_grouping_for("/work/tern/", Some(Grouping::Separate));
        assert_eq!(settings.grouping_for("/work/tern"), Grouping::Separate);
        assert_eq!(settings.grouping_for("/work/other"), Grouping::Repository);
        settings.set_grouping_for("/work/tern", None);
        assert_eq!(settings.grouping_for("/work/tern"), Grouping::Repository);
    }

    #[test]
    fn what_is_written_reads_back() {
        let mut settings = SidebarSettings {
            working_shelf: false,
            grouping: Grouping::RepositoryPath,
            project_sort: ProjectSort::CreatedAt,
            thread_sort: ThreadSort::CreatedAt,
            ..SidebarSettings::default()
        };
        settings.set_grouping_for("/work/tern", Some(Grouping::Separate));
        settings.row_layout.move_item(
            super::super::row_layout::Item::Branch,
            super::super::row_layout::Line::Bottom,
        );
        let mut object = object(r#"{"future": 1}"#);
        settings.write(&mut object);
        assert_eq!(object["future"], json!(1));
        assert_eq!(SidebarSettings::read(&object), settings);
    }
}
