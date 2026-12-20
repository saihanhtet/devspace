extern crate gpui_kit as gpui;

mod files;
mod update;
mod workspace;

use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry, TitleBar};
use gpui_kit::*;

use crate::workspace::Workspace;

actions!(devspace, [OpenFolder, Save, CloseTab, Quit]);

/// Neon Night: near-black indigo chrome, neon only where something is alive
/// (caret, selection, focus, the active tab) and in the code itself.
fn apply_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(err) = registry.load_themes_from_str(include_str!("../themes/neon-night.json")) {
        eprintln!("devspace: theme did not load: {err:#}");
        return;
    }
    if let Some(config) = ThemeRegistry::global(cx).themes().get("Neon Night").cloned() {
        Theme::update(cx, |theme| theme.apply_config(&config));
    }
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

    update::start();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_theme(cx);

            cx.bind_keys([
                KeyBinding::new("cmd-o", OpenFolder, None),
                KeyBinding::new("cmd-s", Save, None),
                KeyBinding::new("cmd-w", CloseTab, None),
                KeyBinding::new("cmd-q", Quit, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());

            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::centered(None, size(px(1280.), px(800.)), cx));

            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| Workspace::new(root, initial_file, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
