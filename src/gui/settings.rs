//! Application settings (not monitor settings), stored in `<config dir>/odyssey-ctl/settings.toml`.

use eframe::egui;
use odyssey_ctl::actions::{self, DisplayInfo};
use odyssey_ctl::config::{load_toml, save_toml};
use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreferredMonitorMissing;

impl PreferredMonitorMissing {
    pub const MESSAGE_KEY: &str = "preferred_monitor_missing";
}

/// Light or dark, or whatever the system uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];

    pub fn key(self) -> &'static str {
        match self {
            ThemeChoice::System => "theme.system",
            ThemeChoice::Light => "theme.light",
            ThemeChoice::Dark => "theme.dark",
        }
    }

    pub fn preference(self) -> egui::ThemePreference {
        match self {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Lang,
    pub theme: ThemeChoice,
    pub allow_unverified: bool,
    /// Closing the window keeps the program in the tray.
    pub close_to_tray: bool,
    /// Start with the window closed (tray only).
    pub start_hidden: bool,
    /// Launched at login (hidden); mirrors the autostart entry.
    pub autostart: bool,
    /// Apply presets from the per-application rules when the focused window changes (KDE).
    pub per_app: bool,
    /// Clicking the desktop applies the no-rule preset (false: the last rule stays).
    pub desktop_resets: bool,
    /// Stable EDID identity of the last monitor selected by the user.
    pub preferred_monitor: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: Lang::from_env(),
            theme: ThemeChoice::System,
            allow_unverified: false,
            close_to_tray: true,
            start_hidden: false,
            autostart: false,
            per_app: false,
            desktop_resets: true,
            preferred_monitor: None,
        }
    }
}

impl Settings {
    /// Resolve a monitor using a snapshot of the connected displays.
    pub fn select_bus(
        &self,
        explicit: Option<u32>,
        displays: &[DisplayInfo],
    ) -> Result<Option<u32>, PreferredMonitorMissing> {
        let Some(id) = &self.preferred_monitor else {
            return Ok(explicit);
        };
        if explicit.is_some() {
            return Ok(explicit);
        }
        if let Some(display) = displays.iter().find(|d| &d.identity == id) {
            return Ok(Some(display.bus));
        }
        let mut samsung = displays.iter().filter(|d| d.samsung);
        match (samsung.next(), samsung.next()) {
            (Some(display), None) => Ok(Some(display.bus)),
            _ => Err(PreferredMonitorMissing),
        }
    }

    pub fn resolve_bus(
        &self,
        explicit: Option<u32>,
    ) -> Result<Option<u32>, PreferredMonitorMissing> {
        if explicit.is_some() || self.preferred_monitor.is_none() {
            Ok(explicit)
        } else {
            self.select_bus(None, &actions::discover())
        }
    }

    pub fn load() -> Self {
        load_toml("settings.toml")
    }

    pub fn save(&self) -> std::io::Result<()> {
        save_toml("settings.toml", self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(bus: u32, identity: &str, samsung: bool) -> DisplayInfo {
        DisplayInfo {
            bus,
            identity: identity.into(),
            name: "monitor".into(),
            samsung,
        }
    }

    #[test]
    fn restores_identity_after_bus_changes_and_honors_an_explicit_bus() {
        let s = Settings {
            preferred_monitor: Some("selected-serial".into()),
            ..Settings::default()
        };
        let displays = [
            display(3, "other", true),
            display(9, "selected-serial", true),
        ];
        assert_eq!(s.select_bus(None, &displays), Ok(Some(9)));
        assert_eq!(s.select_bus(Some(3), &displays), Ok(Some(3)));
        let restored: Settings = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(restored.preferred_monitor, s.preferred_monitor);
    }

    #[test]
    fn missing_preferred_monitor_only_falls_back_to_a_single_samsung() {
        let s = Settings {
            preferred_monitor: Some("connector:DP-1".into()),
            ..Settings::default()
        };
        let displays = [
            display(3, "other", false),
            display(7, "connector:DP-2", true),
            display(9, "another-samsung", true),
        ];
        assert_eq!(s.select_bus(None, &displays[..2]), Ok(Some(7)));
        assert_eq!(s.select_bus(None, &displays), Err(PreferredMonitorMissing));
        assert_eq!(
            s.select_bus(None, &displays[..1]),
            Err(PreferredMonitorMissing)
        );
        assert_eq!(s.select_bus(None, &[]), Err(PreferredMonitorMissing));
        assert_eq!(s.select_bus(Some(3), &[]), Ok(Some(3)));
        assert_eq!(Settings::default().select_bus(None, &displays), Ok(None));
    }

    #[test]
    fn round_trip_and_defaults() {
        let s = Settings {
            language: Lang::It,
            allow_unverified: true,
            start_hidden: true,
            ..Default::default()
        };
        let text = toml::to_string(&s).unwrap();
        assert!(text.contains("language = \"it\"") && text.contains("start_hidden = true"));
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
        let partial: Settings = toml::from_str("language = \"en\"").unwrap();
        assert!(!partial.allow_unverified && partial.close_to_tray && !partial.autostart);
        assert!(!partial.per_app && partial.desktop_resets);
        assert_eq!(partial.theme, ThemeChoice::System);
    }
}
