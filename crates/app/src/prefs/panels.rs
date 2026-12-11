//! The placement, visibility and last split size of the workspace surfaces.

use serde_json::{Map, Value, json};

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
            (Self::Tools, Dock::Right) => 520,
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

    pub(super) fn read(value: &Value) -> Self {
        let key = |key: &str| value.get(key).and_then(Value::as_str);
        let extent = |key: &str, surface: Surface, dock: Dock| {
            value
                .get(key)
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok())
                .filter(|value| {
                    (surface.min_extent(dock)..=Surface::max_extent(dock)).contains(value)
                })
                .unwrap_or_else(|| surface.default_extent(dock))
        };
        let mut layouts = Self {
            tools: PanelLayout {
                dock: key("panelPosition")
                    .and_then(Dock::from_key)
                    .unwrap_or_default(),
                mode: key("panelMode")
                    .and_then(PanelMode::from_key)
                    .unwrap_or_default(),
                // Keep using the width key written by earlier versions.
                width: extent("panelWidth", Surface::Tools, Dock::Right),
                height: extent("panelHeight", Surface::Tools, Dock::Bottom),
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

    pub(super) fn write(self, object: &mut Map<String, Value>) {
        object.extend(
            [
                ("panelPosition", json!(self.tools.dock.key())),
                ("panelMode", json!(self.tools.mode.key())),
                ("panelWidth", json!(self.tools.width)),
                ("panelHeight", json!(self.tools.height)),
                ("terminalDrawerPosition", json!(self.terminal.dock.key())),
                ("terminalDrawerMode", json!(self.terminal.mode.key())),
                ("terminalDrawerWidth", json!(self.terminal.width)),
                ("terminalDrawerHeight", json!(self.terminal.height)),
            ]
            .map(|(key, value)| (key.to_owned(), value)),
        );
    }
}
