extern crate gpui_kit as gpui;

mod files;
mod hud;
mod settings;
mod terminal;
mod update;
mod workspace;

use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry, TitleBar};
use gpui_kit::*;

use crate::settings::Settings;
use crate::workspace::Workspace;

actions!(
    devspace,
    [
        OpenFolder,
        Save,
        CloseTab,
        Quit,
        OpenSettings,
        NextTheme,
        ToggleSidebar,
        FontBigger,
        FontSmaller,
        FontReset,
        ToggleTerminal,
        QuickOpen,
        CommandPalette,
    ]
);

/// Every command: its name, shortcut and action. The command palette, the Settings shortcut
/// list and the README all follow this list. `None` actions are handled inside the editor.
pub fn commands() -> Vec<(&'static str, &'static str, Option<Box<dyn Action>>)> {
    vec![
        ("Go to file", "⌘P", Some(Box::new(QuickOpen))),
        ("Command palette", "⌘⇧P", Some(Box::new(CommandPalette))),
        ("Open folder", "⌘O", Some(Box::new(OpenFolder))),
        ("Save", "⌘S", Some(Box::new(Save))),
        ("Close tab", "⌘W", Some(Box::new(CloseTab))),
        ("Find in file", "⌘F", None),
        ("Toggle terminal", "⌃`", Some(Box::new(ToggleTerminal))),
        ("Settings", "⌘,", Some(Box::new(OpenSettings))),
        ("Next theme", "⌘K ⌘T", Some(Box::new(NextTheme))),
        ("Toggle sidebar", "⌘B", Some(Box::new(ToggleSidebar))),
        ("Bigger font", "⌘=", Some(Box::new(FontBigger))),
        ("Smaller font", "⌘-", Some(Box::new(FontSmaller))),
        ("Reset font", "⌘0", Some(Box::new(FontReset))),
        ("Quit", "⌘Q", Some(Box::new(Quit))),
    ]
}

/// Loads the bundled themes (Holo HUD is the default, Neon Night the alternate), then the
/// user's settings on top.
fn apply_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let registry = ThemeRegistry::global_mut(cx);
    for json in [include_str!("../themes/holo-hud.json"), include_str!("../themes/neon-night.json")] {
        if let Err(err) = registry.load_themes_from_str(json) {
            eprintln!("devspace: theme did not load: {err:#}");
        }
    }
    let settings = Settings::load();
    settings.apply(cx);
    cx.set_global(settings);
}

fn main() {
    // `devspace [folder | file]`: a file opens its folder with the file open; default is the current directory.
    let target = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().expect("a current directory"));
    let target = target.canonicalize().unwrap_or(target);
    let (root, initial_file) = match target.parent() {
        Some(parent) if target.is_file() => (parent.to_path_buf(), Some(target.clone())),
        _ => (target, None),
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_theme(cx);
            update::start();

            cx.bind_keys([
                KeyBinding::new("cmd-o", OpenFolder, None),
                KeyBinding::new("cmd-s", Save, None),
                KeyBinding::new("cmd-w", CloseTab, None),
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-,", OpenSettings, None),
                KeyBinding::new("cmd-k cmd-t", NextTheme, None),
                KeyBinding::new("cmd-b", ToggleSidebar, None),
                KeyBinding::new("cmd-=", FontBigger, None),
                KeyBinding::new("cmd--", FontSmaller, None),
                KeyBinding::new("cmd-0", FontReset, None),
                KeyBinding::new("ctrl-`", ToggleTerminal, None),
                KeyBinding::new("cmd-p", QuickOpen, None),
                KeyBinding::new("cmd-shift-p", CommandPalette, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_action(|_: &NextTheme, cx| Settings::update(cx, |s| s.theme = s.next_theme()));
            cx.on_action(|_: &ToggleSidebar, cx| Settings::update(cx, |s| s.show_sidebar = !s.show_sidebar));
            cx.on_action(|_: &FontBigger, cx| Settings::update(cx, |s| s.font_size += 1.0));
            cx.on_action(|_: &FontSmaller, cx| Settings::update(cx, |s| s.font_size -= 1.0));
            cx.on_action(|_: &FontReset, cx| Settings::update(cx, |s| s.font_size = Settings::default_font_size()));

            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::centered(None, size(px(1280.), px(800.)), cx));

            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| Workspace::new(root, initial_file, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
