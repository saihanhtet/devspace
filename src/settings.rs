//! User settings: one small JSON file, read once at launch, written on a background thread
//! after each change. `~/Library/Application Support/devspace/settings.json`.

use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

/// Themes bundled with the app, in the order ⌘K ⌘T cycles through them.
pub const THEMES: [&str; 2] = ["Holo HUD", "Neon Night"];
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 10.0..=24.0;
const DEFAULT_FONT_SIZE: f32 = 13.0;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    pub font_size: f32,
    pub auto_update: bool,
    pub show_sidebar: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: THEMES[0].to_string(),
            font_size: DEFAULT_FONT_SIZE,
            auto_update: true,
            show_sidebar: true,
        }
    }
}

impl Global for Settings {}

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/devspace/settings.json"))
}

impl Settings {
    /// Blocking, but a few bytes and once, before the first window.
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    fn save(&self, cx: &App) {
        let (Some(path), Ok(json)) = (path(), serde_json::to_string_pretty(self)) else {
            return;
        };
        cx.background_spawn(async move {
            if let Some(dir) = path.parent() {
                _ = std::fs::create_dir_all(dir);
            }
            if let Err(err) = std::fs::write(&path, json) {
                eprintln!("devspace: settings not saved: {err}");
            }
        })
        .detach();
    }

    /// Changes the settings, applies them to the theme and windows, and saves them.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
        let mut settings = cx.global::<Settings>().clone();
        change(&mut settings);
        settings.font_size = settings.font_size.clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
        settings.apply(cx);
        settings.save(cx);
        cx.set_global(settings);
        cx.refresh_windows();
    }

    /// Applies theme, font size and the update switch. The theme resets font sizes, so the
    /// user's size goes on after it.
    pub fn apply(&self, cx: &mut App) {
        let name = if THEMES.contains(&self.theme.as_str()) { self.theme.as_str() } else { THEMES[0] };
        if let Some(config) = ThemeRegistry::global(cx).themes().get(name).cloned() {
            Theme::update(cx, |theme| theme.apply_config(&config));
        }
        let size = px(self.font_size.clamp(*FONT_SIZES.start(), *FONT_SIZES.end()));
        Theme::update(cx, |theme| {
            theme.mono_font_size = size;
            theme.font_size = size;
        });
        crate::update::set_enabled(self.auto_update);
    }

    pub fn next_theme(&self) -> String {
        let ix = THEMES.iter().position(|t| *t == self.theme).unwrap_or(0);
        THEMES[(ix + 1) % THEMES.len()].to_string()
    }

    pub fn default_font_size() -> f32 {
        DEFAULT_FONT_SIZE
    }
}
