//! The placement, visibility and last split size of the workspace surfaces.

use serde_json::{Map, Value, json};

pub mod sizes;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Dock {
    #[default]
    Right,
    Bottom,
}

impl Dock {
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "right" => Some(Self::Right),
            "bottom" => Some(Self::Bottom),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Bottom => "bottom",
        }
    }

    pub const fn other(self) -> Self {
        match self {
            Self::Right => Self::Bottom,
            Self::Bottom => Self::Right,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PanelMode {
    #[default]
    Collapsed,
    Expanded,
    Maximized,
}

impl PanelMode {
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "collapsed" => Some(Self::Collapsed),
            "expanded" => Some(Self::Expanded),
            "maximized" => Some(Self::Maximized),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Collapsed => "collapsed",
            Self::Expanded => "expanded",
            Self::Maximized => "maximized",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Tools,
    Terminal,
}

impl Surface {
    pub const fn other(self) -> Self {
        match self {
            Self::Tools => Self::Terminal,
            Self::Terminal => Self::Tools,
        }
    }

    pub const fn default_extent(self, dock: Dock) -> u16 {
        match (self, dock) {
            (Self::Tools, Dock::Right) => 360,
            (Self::Tools, Dock::Bottom) => 360,
            (Self::Terminal, Dock::Right) => 420,
            (Self::Terminal, Dock::Bottom) => 300,
        }
    }

    pub const fn min_extent(self, dock: Dock) -> u16 {
        match (self, dock) {
            (Self::Tools, Dock::Right) => 360,
            (Self::Terminal, Dock::Right) => 280,
            (Self::Tools, Dock::Bottom) => 180,
            (Self::Terminal, Dock::Bottom) => 120,
        }
    }

    pub const fn max_extent(dock: Dock) -> u16 {
        match dock {
            Dock::Right => 1200,
            Dock::Bottom => 1000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelLayout {
    pub dock: Dock,
    pub mode: PanelMode,
    width: u16,
    height: u16,
}

impl PanelLayout {
    pub fn extent(self, dock: Dock) -> f32 {
        f32::from(match dock {
            Dock::Right => self.width,
            Dock::Bottom => self.height,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelLayouts {
    pub tools: PanelLayout,
    pub terminal: PanelLayout,
}

impl Default for PanelLayouts {
    fn default() -> Self {
        Self::read(&Value::Null)
    }
}

impl PanelLayouts {
    pub fn get(self, surface: Surface) -> PanelLayout {
        match surface {
            Surface::Tools => self.tools,
            Surface::Terminal => self.terminal,
        }
    }

    fn get_mut(&mut self, surface: Surface) -> &mut PanelLayout {
        match surface {
            Surface::Tools => &mut self.tools,
            Surface::Terminal => &mut self.terminal,
        }
    }

    pub fn move_to(&mut self, surface: Surface, dock: Dock) {
        self.get_mut(surface).dock = dock;
    }

    pub fn set_mode(&mut self, surface: Surface, mode: PanelMode) {
        self.get_mut(surface).mode = mode;
        if mode == PanelMode::Maximized {
            let other = self.get_mut(surface.other());
            if other.mode == PanelMode::Maximized {
                other.mode = PanelMode::Expanded;
            }
        }
    }

    pub fn resize(&mut self, surface: Surface, dock: Dock, pixels: f32) {
        let extent =
            (pixels.round() as u16).clamp(surface.min_extent(dock), Surface::max_extent(dock));
        let layout = self.get_mut(surface);
        match dock {
            Dock::Right => layout.width = extent,
            Dock::Bottom => layout.height = extent,
        }
    }

    /// The layout kept in the settings file, with the default for what is
    /// missing or not allowed, and for the tool panel's size.
    pub fn read(value: &Value) -> Self {
        let key = |key: &str| value.get(key).and_then(Value::as_str);
        let extent = |key: &str, surface: Surface, dock: Dock| {
            saved_extent(value, key, surface, dock).unwrap_or_else(|| surface.default_extent(dock))
        };
        let mut layouts = Self {
            tools: PanelLayout {
                dock: key("panelPosition")
                    .and_then(Dock::from_key)
                    .unwrap_or_default(),
                mode: key("panelMode")
                    .and_then(PanelMode::from_key)
                    .unwrap_or_default(),
                // The sizes the user gives it are in [`sizes`]. The one that
                // earlier versions kept for all, `panelWidth` and
                // `panelHeight`, is not read: every thread never resized would
                // open at it, and resizing one there would not change it.
                width: Surface::Tools.default_extent(Dock::Right),
                height: Surface::Tools.default_extent(Dock::Bottom),
            },
            terminal: PanelLayout {
                dock: key("terminalDrawerPosition")
                    .and_then(Dock::from_key)
                    .unwrap_or(Dock::Bottom),
                mode: key("terminalDrawerMode")
                    .and_then(PanelMode::from_key)
                    .unwrap_or_default(),
                width: extent("terminalDrawerWidth", Surface::Terminal, Dock::Right),
                height: extent("terminalDrawerHeight", Surface::Terminal, Dock::Bottom),
            },
        };
        if layouts.tools.mode == PanelMode::Maximized {
            layouts.set_mode(Surface::Tools, PanelMode::Maximized);
        }
        layouts
    }

    /// Puts the layout in the settings file's object, without the tool panel's
    /// size, which [`sizes::PanelSizes::write`] writes.
    pub fn write(self, object: &mut Map<String, Value>) {
        object.extend(
            [
                ("panelPosition", json!(self.tools.dock.key())),
                ("panelMode", json!(self.tools.mode.key())),
                ("terminalDrawerPosition", json!(self.terminal.dock.key())),
                ("terminalDrawerMode", json!(self.terminal.mode.key())),
                ("terminalDrawerWidth", json!(self.terminal.width)),
                ("terminalDrawerHeight", json!(self.terminal.height)),
            ]
            .map(|(key, value)| (key.to_owned(), value)),
        );
    }
}

/// The extent `value` has at `key`, if `surface` can have it at `dock`.
fn saved_extent(value: &Value, key: &str, surface: Surface, dock: Dock) -> Option<u16> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
        .filter(|value| (surface.min_extent(dock)..=Surface::max_extent(dock)).contains(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout a settings file with `text` gives.
    fn parse(text: &str) -> PanelLayouts {
        PanelLayouts::read(&serde_json::from_str(text).unwrap())
    }

    /// `layouts` as the settings file gives them back.
    fn saved(layouts: PanelLayouts) -> PanelLayouts {
        let mut object = Map::new();
        layouts.write(&mut object);
        PanelLayouts::read(&Value::Object(object))
    }

    /// A panel dragged wide in an earlier version opened that wide in every
    /// new thread, and resizing it there did not help the next one.
    #[test]
    fn the_panel_size_of_an_earlier_version_is_not_used_and_goes_at_the_next_save() {
        let layouts = parse(r#"{"panelPosition":"bottom","panelWidth":1200,"panelHeight":1000}"#);
        assert_eq!(layouts.tools.dock, Dock::Bottom);
        assert_eq!(layouts.tools.extent(Dock::Right), 360.);
        assert_eq!(layouts.tools.extent(Dock::Bottom), 360.);
        let mut object = Map::new();
        layouts.write(&mut object);
        assert!(!object.contains_key("panelWidth") && !object.contains_key("panelHeight"));
        assert_eq!(saved(layouts), layouts);
    }

    #[test]
    fn invalid_panel_prefs_default_individually() {
        let layouts = parse(
            r#"{"panelPosition":"left","panelMode":"maximized",
                "terminalDrawerMode":"maximized","terminalDrawerWidth":-1,
                "terminalDrawerHeight":540,"terminalDrawerPosition":"right"}"#,
        );
        assert_eq!(layouts.tools.dock, Dock::Right);
        assert_eq!(layouts.tools.mode, PanelMode::Maximized);
        assert_eq!(layouts.terminal.dock, Dock::Right);
        assert_eq!(layouts.terminal.mode, PanelMode::Expanded);
        assert_eq!(layouts.terminal.extent(Dock::Right), 420.);
        assert_eq!(layouts.terminal.extent(Dock::Bottom), 540.);
        let too_wide = parse(r#"{"terminalDrawerWidth":2000,"terminalDrawerHeight":null}"#);
        assert_eq!(too_wide, PanelLayouts::default());
    }

    #[test]
    fn both_panel_positions_and_modes_and_the_drawers_size_round_trip() {
        let mut layouts = PanelLayouts::default();
        layouts.move_to(Surface::Tools, Dock::Bottom);
        layouts.move_to(Surface::Terminal, Dock::Right);
        layouts.resize(Surface::Terminal, Dock::Right, 560.4);
        layouts.resize(Surface::Terminal, Dock::Bottom, 220.);
        layouts.set_mode(Surface::Tools, PanelMode::Maximized);
        layouts.set_mode(Surface::Terminal, PanelMode::Maximized);
        assert_eq!(layouts.tools.mode, PanelMode::Expanded);
        assert_eq!(layouts.terminal.extent(Dock::Right), 560.);
        assert_eq!(layouts.terminal.extent(Dock::Bottom), 220.);
        assert_eq!(saved(layouts), layouts);
        layouts.set_mode(Surface::Terminal, PanelMode::Collapsed);
        assert_eq!(saved(layouts), layouts);
    }
}
