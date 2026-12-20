//! One `Workspace` entity per window: the folder, its file tree, the open files and the editor area.
//! Rule: render never touches the disk. Reads, writes and the tree scan run on background threads.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use notify::Watcher;

use gpui_kit::component::{
    ActiveTheme, Sizable, TitleBar,
    command::{Command, CommandItem, CommandState},
    switch::Switch,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, InputEvent, Position, TabSize},
    list::ListItem,
    resizable::{h_resizable, resizable_panel, v_resizable},
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    tree::{TreeState, tree},
    v_flex,
};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::settings::{self, Settings};
use crate::terminal::{Shell, Terminal, TerminalEvent};
use crate::{
    CloseTab, CommandPalette, OpenFolder, OpenSettings, QuickOpen, Save, ToggleTerminal, commands, files, hud,
};

#[derive(Clone, Copy, PartialEq)]
enum PaletteKind {
    Files,
    Commands,
}

struct Palette {
    kind: PaletteKind,
    state: Entity<CommandState>,
}

struct OpenFile {
    path: PathBuf,
    editor: Entity<EditorState>,
    dirty: bool,
    _changes: Subscription,
}

pub struct Workspace {
    root: PathBuf,
    tree: Entity<TreeState>,
    files: Vec<OpenFile>,
    active: Option<usize>,
    branch: Option<String>,
    show_settings: bool,
    terminal: Option<Entity<Terminal>>,
    show_terminal: bool,
    file_index: Vec<PathBuf>,
    palette: Option<Palette>,
    focus: FocusHandle,
    _scan: Task<()>,
    _watch: Option<(notify::RecommendedWatcher, Task<()>)>,
    _settings: Subscription,
    _terminal_events: Option<Subscription>,
}

impl Workspace {
    pub fn new(root: PathBuf, initial_file: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            root,
            tree: cx.new(|cx| TreeState::new(cx)),
            files: Vec::new(),
            active: None,
            branch: None,
            show_settings: false,
            terminal: None,
            show_terminal: false,
            file_index: Vec::new(),
            palette: None,
            focus,
            _scan: Task::ready(()),
            _watch: None,
            _settings: cx.observe_global::<Settings>(|_, cx| cx.notify()),
            _terminal_events: None,
        };
        this.load_root(window, cx);
        if let Some(path) = initial_file {
            this.open_file(path, window, cx);
        }
        this
    }

    fn load_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_window_title(&files::file_name(&self.root));
        self.watch_root(cx);
        self.rescan(cx);
        cx.notify();
    }

    /// Watches the folder (FSEvents) and rescans after changes settle for 200 ms, so a
    /// checkout or a generator touching many files costs one rescan.
    fn watch_root(&mut self, cx: &mut Context<Self>) {
        self._watch = None;
        let root = self.root.clone();
        let (gitignore, _) = ignore::gitignore::Gitignore::new(root.join(".gitignore"));
        let (tx, rx) = smol::channel::unbounded::<()>();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            if event.paths.iter().any(|path| files::affects_tree(&root, &gitignore, path)) {
                _ = tx.try_send(());
            }
        });
        let Ok(mut watcher) = watcher else { return };
        if watcher.watch(&self.root, notify::RecursiveMode::Recursive).is_err() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                while rx.try_recv().is_ok() {}
                if this.update(cx, |this, cx| this.rescan(cx)).is_err() {
                    break;
                }
            }
        });
        self._watch = Some((watcher, task));
    }

    /// Scans the folder off the UI thread and swaps in the new tree, keeping open folders
    /// open and the selected row selected.
    fn rescan(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let tree = self.tree.clone();
        let scan = cx.background_spawn(async move {
            let nodes = files::scan_tree(&root);
            let mut index = Vec::new();
            files::flatten(&nodes, &mut index);
            (nodes, index, files::git_branch(&root))
        });
        self._scan = cx.spawn(async move |this, cx| {
            let (nodes, index, branch) = scan.await;
            _ = tree.update(cx, |state, cx| {
                let mut expanded = HashSet::new();
                let mut ix = 0;
                while let Some(entry) = state.entry(ix) {
                    if entry.is_folder() && entry.is_expanded() {
                        expanded.insert(entry.item().id.to_string());
                    }
                    ix += 1;
                }
                let selected = state.selected_item().map(|item| item.id.clone());
                state.set_items(files::to_tree_items(nodes, &expanded), cx);
                if let Some(ix) = selected.and_then(|id| state.index_of(&id)) {
                    state.set_selected_index(Some(ix), cx);
                }
            });
            _ = this.update(cx, |this, cx| {
                this.branch = branch;
                this.file_index = index;
                cx.notify();
            });
        });
    }

    fn open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = paths
                .await
                .ok()
                .and_then(|result| result.ok())
                .flatten()
                .and_then(|paths| paths.into_iter().next())
            else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                // FSEvents reports resolved paths; the watcher matches them against this.
                this.root = path.canonicalize().unwrap_or(path);
                this.load_root(window, cx);
            });
        })
        .detach();
    }

    fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.files.iter().position(|f| f.path == path) {
            self.activate(ix, window, cx);
            return;
        }
        let read_path = path.clone();
        let read = cx.background_spawn(async move { std::fs::read_to_string(&read_path) });
        cx.spawn_in(window, async move |this, cx| {
            // Binary and non-UTF-8 files fail here and stay closed for now.
            let Ok(content) = read.await else { return };
            _ = this.update_in(cx, |this, window, cx| this.add_file(path, content, window, cx));
        })
        .detach();
    }

    fn add_file(&mut self, path: PathBuf, content: String, window: &mut Window, cx: &mut Context<Self>) {
        // Two quick clicks can race two reads of one file.
        if let Some(ix) = self.files.iter().position(|f| f.path == path) {
            self.activate(ix, window, cx);
            return;
        }
        let language = files::language_for(&path);
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .indent_guides(true)
                .tab_size(TabSize { tab_size: 4, hard_tabs: false })
                .soft_wrap(false)
                .searchable(true)
                .default_value(content)
        });
        // Open at the top, with the cursor on the first line.
        editor.update(cx, |state, cx| state.set_cursor_position(Position::new(0, 0), window, cx));
        let changes = cx.subscribe(&editor, |this, editor, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            if let Some(file) = this.files.iter_mut().find(|f| f.editor == editor) {
                if !file.dirty {
                    file.dirty = true;
                    cx.notify();
                }
            }
        });
        self.files.push(OpenFile { path, editor, dirty: false, _changes: changes });
        self.activate(self.files.len() - 1, window, cx);
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(ix) else { return };
        file.editor.focus_handle(cx).focus(window, cx);
        self.active = Some(ix);
        self.show_settings = false;
        cx.notify();
    }

    /// ⌃`: shows the terminal (starting a shell in the folder if none is running) or hides it.
    fn toggle_terminal(&mut self, _: &ToggleTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_terminal {
            self.show_terminal = false;
            match self.active {
                Some(ix) => self.activate(ix, window, cx),
                None => self.focus.focus(window, cx),
            }
            cx.notify();
            return;
        }
        let needs_shell = self.terminal.as_ref().is_none_or(|t| t.read(cx).exited());
        if needs_shell {
            match Shell::start(self.root.clone()) {
                Ok(shell) => {
                    let terminal = cx.new(|cx| Terminal::new(shell, cx));
                    self._terminal_events = Some(cx.subscribe(&terminal, |_, _, _: &TerminalEvent, cx| cx.notify()));
                    self.terminal = Some(terminal);
                }
                Err(err) => {
                    eprintln!("devspace: terminal did not start: {err:#}");
                    return;
                }
            }
        }
        self.show_terminal = true;
        if let Some(terminal) = &self.terminal {
            terminal.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn render_terminal_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, ring) = (theme.muted_foreground, theme.ring);
        v_flex()
            .relative()
            .size_full()
            .child(
                h_flex()
                    .h(px(28.))
                    .px_3()
                    .gap_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(hud::label("Terminal", muted))
                    .child(hud::label(files::file_name(&self.root), muted.opacity(0.6))),
            )
            .child(div().flex_1().min_h_0().when_some(self.terminal.clone(), |this, t| this.child(t)))
            .child(hud::brackets(ring.opacity(0.45)))
    }

    fn quick_open(&mut self, _: &QuickOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(PaletteKind::Files, window, cx);
    }

    fn command_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(PaletteKind::Commands, window, cx);
    }

    fn open_palette(&mut self, kind: PaletteKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.as_ref().is_some_and(|p| p.kind == kind) {
            self.close_palette(window, cx);
            return;
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.focus_handle(cx).focus(window, cx);
        self.palette = Some(Palette { kind, state });
        cx.notify();
    }

    /// Closes the palette. Focus goes back to the editor unless the chosen command moved it.
    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = self.palette.take() else { return };
        if palette.state.focus_handle(cx).contains_focused(window, cx) {
            match self.active {
                Some(ix) if !self.show_settings => self.activate(ix, window, cx),
                _ => self.focus.focus(window, cx),
            }
        }
        cx.notify();
    }

    fn render_palette(&self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let on_cancel = {
            let view = view.clone();
            // Runs while the palette's state is still borrowed, so closing (which reads that
            // state) waits until the current update finishes.
            move |window: &mut Window, cx: &mut App| {
                let view = view.clone();
                window.defer(cx, move |window, cx| {
                    _ = view.update(cx, |this, cx| this.close_palette(window, cx));
                });
            }
        };
        let command = Command::new(&palette.state).on_cancel(on_cancel).max_h(px(420.));
        match palette.kind {
            PaletteKind::Files => command
                .placeholder("Go to file")
                .items(self.file_index.iter().map(|path| {
                    let relative = path.strip_prefix(&self.root).unwrap_or(path);
                    CommandItem::new()
                        .label(relative.to_string_lossy().to_string())
                        .keywords([files::file_name(path)])
                }))
                .on_confirm(move |ix, window, cx| {
                    _ = view.update(cx, |this, cx| {
                        let path = this.file_index.get(ix.row).cloned();
                        this.close_palette(window, cx);
                        if let Some(path) = path {
                            this.open_file(path, window, cx);
                        }
                    });
                }),
            PaletteKind::Commands => command
                .placeholder("Run a command")
                .items(commands().into_iter().filter_map(|(name, key, action)| {
                    Some(CommandItem::new().label(name).keywords([key]).action(action?))
                }))
                .on_confirm(move |_, window, cx| {
                    _ = view.update(cx, |this, cx| this.close_palette(window, cx));
                }),
        }
    }

    fn toggle_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings = !self.show_settings;
        if !self.show_settings {
            if let Some(ix) = self.active {
                self.activate(ix, window, cx);
            }
        }
        cx.notify();
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.write_file(ix, cx).detach_and_log_err(cx);
        }
    }

    /// Writes the buffer on a background thread. The file turns clean only if nothing was
    /// typed while it was being written.
    fn write_file(&mut self, ix: usize, cx: &mut Context<Self>) -> Task<anyhow::Result<()>> {
        let file = &self.files[ix];
        let text = file.editor.read(cx).value().to_string();
        let path = file.path.clone();
        let editor = file.editor.clone();
        let write = cx.background_spawn(async move { std::fs::write(&path, &text).map(|_| text) });
        cx.spawn(async move |this, cx| {
            let saved = write.await?;
            this.update(cx, |this, cx| {
                let unchanged = editor.read(cx).value().as_ref() == saved.as_str();
                if let Some(file) = this.files.iter_mut().find(|f| f.editor == editor) {
                    file.dirty = !unchanged;
                    cx.notify();
                }
            })?;
            Ok(())
        })
    }

    fn close_active(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close(ix, window, cx);
        }
    }

    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(ix) else { return };
        if !file.dirty {
            self.remove(ix, window, cx);
            return;
        }
        let message = format!("Save changes to {}?", files::file_name(&file.path));
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some("Your changes are lost if you don't save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        let editor = file.editor.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(choice) = answer.await else { return };
            if choice == 0 {
                let Ok(write) = this.update(cx, |this, cx| {
                    this.files.iter().position(|f| f.editor == editor).map(|ix| this.write_file(ix, cx))
                }) else {
                    return;
                };
                // Keep the tab when the write fails, so nothing is lost.
                if let Some(write) = write {
                    if write.await.is_err() {
                        return;
                    }
                }
            }
            if choice <= 1 {
                _ = this.update_in(cx, |this, window, cx| {
                    if let Some(ix) = this.files.iter().position(|f| f.editor == editor) {
                        this.remove(ix, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn remove(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.files.remove(ix);
        self.active = match self.active {
            _ if self.files.is_empty() => None,
            Some(active) if active > ix => Some(active - 1),
            Some(active) if active == ix => Some(ix.min(self.files.len() - 1)),
            other => other,
        };
        match self.active {
            Some(active) => self.activate(active, window, cx),
            None => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    fn active_file(&self) -> Option<&OpenFile> {
        self.active.and_then(|ix| self.files.get(ix))
    }

    fn relative_path(&self, file: &OpenFile) -> String {
        file.path
            .strip_prefix(&self.root)
            .unwrap_or(&file.path)
            .to_string_lossy()
            .to_string()
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        TitleBar::new().child(
            h_flex()
                .gap_2()
                .text_xs()
                .child(hud::label("devspace", theme.ring))
                .child(div().text_color(theme.border).child("//"))
                .child(div().text_color(theme.foreground).child(files::file_name(&self.root)))
                .when_some(self.active_file(), |this, file| {
                    this.child(div().text_color(theme.muted_foreground).child("/"))
                        .child(div().text_color(theme.muted_foreground).child(self.relative_path(file)))
                }),
        )
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        tree(&self.tree, move |ix, entry, _selected, _window, cx| {
            view.update(cx, |_, cx| {
                let item = entry.item();
                let icon = if !entry.is_folder() {
                    IconName::File
                } else if entry.is_expanded() {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                };
                ListItem::new(ix)
                    .w_full()
                    .h(px(24.))
                    .rounded(cx.theme().radius)
                    .px_2()
                    .pl(px(12.) * entry.depth() + px(8.))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_color(cx.theme().muted_foreground).child(icon))
                            .child(item.label.clone()),
                    )
                    .on_click(cx.listener({
                        let item = item.clone();
                        move |this, _, window, cx| {
                            if !item.is_folder() {
                                this.open_file(PathBuf::from(item.id.as_str()), window, cx);
                            }
                        }
                    }))
            })
        })
        .text_sm()
        .p_1()
        .flex_1()
        .text_color(cx.theme().sidebar_foreground)
    }

    /// Sidebar: an `EXPLORER` readout over the tree, framed by corner brackets.
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, ring, sidebar) = (theme.muted_foreground, theme.ring, theme.sidebar);
        v_flex()
            .relative()
            .size_full()
            .bg(sidebar)
            .child(
                h_flex()
                    .h(px(32.))
                    .px_3()
                    .justify_between()
                    .child(hud::label("Explorer", muted))
                    .child(hud::label(files::file_name(&self.root), muted.opacity(0.6))),
            )
            .child(self.render_tree(cx))
            .child(hud::brackets(ring.opacity(0.45)))
    }

    fn render_tabs(&self, active: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        TabBar::new("open-files")
            .underline()
            .selected_index(active)
            .children(self.files.iter().enumerate().map(|(ix, file)| {
                Tab::new()
                    .label(files::file_name(&file.path))
                    .pl_3()
                    .when(file.dirty, |tab| {
                        tab.prefix(div().ml_2().size(px(8.)).rounded_full().bg(muted))
                    })
                    .suffix(
                        Button::new(("close-tab", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close(ix, window, cx);
                            })),
                    )
            }))
            .on_click(cx.listener(|this, ix: &usize, window, cx| this.activate(*ix, window, cx)))
    }

    /// The editor area, with the terminal panel under it when it is open.
    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.show_terminal {
            return self.render_editor_area(cx);
        }
        v_resizable("editor-terminal")
            .child(resizable_panel().child(self.render_editor_area(cx)))
            .child(resizable_panel().size(px(280.)).child(self.render_terminal_panel(cx)))
            .into_any_element()
    }

    fn render_editor_area(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.show_settings {
            return self.render_settings(cx).into_any_element();
        }
        let Some(active) = self.active else {
            return self.render_empty(cx).into_any_element();
        };
        let ring = cx.theme().ring;
        v_flex()
            .relative()
            .size_full()
            .min_w_0()
            .child(self.render_tabs(active, cx))
            .child(
                Editor::new(&self.files[active].editor)
                    .bordered(false)
                    .p_0()
                    .flex_1()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size),
            )
            .child(hud::brackets(ring.opacity(0.45)))
            .into_any_element()
    }

    /// Idle screen: the reticle around the wordmark, shortcuts below.
    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let keycap = |key: &'static str| hud::keycap(key, theme.ring.opacity(0.35), theme.foreground);
        let shortcut = |key: &'static str, label: &'static str| {
            h_flex()
                .gap_3()
                .child(keycap(key))
                .child(hud::label(label, theme.muted_foreground))
        };
        v_flex()
            .relative()
            .size_full()
            .items_center()
            .justify_center()
            .gap_10()
            .child(hud::reticle(
                theme.ring,
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_size(px(24.)).text_color(theme.foreground).child("DEVSPACE"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(hud::light(theme.ring))
                            .child(hud::label("System ready", theme.ring)),
                    ),
            ))
            .child(
                v_flex()
                    .gap_2()
                    .text_xs()
                    .child(shortcut("⌘O", "Open folder"))
                    .child(shortcut("⌘S", "Save"))
                    .child(shortcut("⌘W", "Close tab"))
                    .child(shortcut("⌘,", "Settings")),
            )
            .child(hud::brackets(theme.ring.opacity(0.45)))
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = cx.global::<Settings>().clone();
        let theme = cx.theme();
        let (muted, ring, fg, border) = (theme.muted_foreground, theme.ring, theme.foreground, theme.border);
        let section = |title: &'static str, body: AnyElement| {
            v_flex()
                .gap_3()
                .pb_6()
                .border_b_1()
                .border_color(border)
                .child(hud::label(title, muted))
                .child(body)
        };

        let themes = h_flex().gap_2().children(settings::THEMES.iter().enumerate().map(|(ix, name)| {
            let selected = settings.theme == *name;
            Button::new(("theme", ix))
                .label(*name)
                .small()
                .when(selected, |b| b.primary())
                .when(!selected, |b| b.outline())
                .on_click(move |_, _, cx| Settings::update(cx, |s| s.theme = name.to_string()))
        }));

        let font = h_flex()
            .gap_3()
            .child(
                Button::new("font-smaller")
                    .label("-")
                    .small()
                    .outline()
                    .on_click(|_, _, cx| Settings::update(cx, |s| s.font_size -= 1.0)),
            )
            .child(div().w(px(40.)).flex().justify_center().text_color(fg).child(format!("{}", settings.font_size)))
            .child(
                Button::new("font-bigger")
                    .label("+")
                    .small()
                    .outline()
                    .on_click(|_, _, cx| Settings::update(cx, |s| s.font_size += 1.0)),
            );

        let status = if crate::update::available() {
            "Checks GitHub Releases at launch, on wake and every 10 minutes. New versions run on next launch."
        } else {
            "This build cannot update itself (dev build or unsigned). Installed releases can."
        };
        let updates = v_flex()
            .gap_2()
            .child(
                Switch::new("auto-update")
                    .checked(settings.auto_update)
                    .label("Install updates automatically")
                    .on_click(|checked, _, cx| Settings::update(cx, |s| s.auto_update = *checked)),
            )
            .child(div().text_xs().text_color(muted).child(format!("v{} · {status}", env!("CARGO_PKG_VERSION"))));

        let shortcuts = v_flex().gap_2().children(commands().into_iter().map(|(action, key, _)| {
            h_flex()
                .gap_3()
                .text_xs()
                .child(div().w(px(72.)).child(hud::keycap(key, ring.opacity(0.35), fg)))
                .child(hud::label(action, muted))
        }));

        div()
            .relative()
            .size_full()
            .child(
                v_flex()
                    .id("settings")
                    .size_full()
                    .overflow_y_scroll()
                    .px_10()
                    .py_8()
                    .child(
                        v_flex()
                            .max_w(px(640.))
                            .gap_6()
                            .child(
                                h_flex()
                                    .justify_between()
                                    .child(hud::label("Settings", ring))
                                    .child(hud::label("⌘, to close", muted)),
                            )
                            .child(section("Theme", themes.into_any_element()))
                            .child(section("Font size", font.into_any_element()))
                            .child(section("Updates", updates.into_any_element()))
                            .child(section("Keyboard shortcuts", shortcuts.into_any_element())),
                    ),
            )
            .child(hud::brackets(ring.opacity(0.45)))
    }

    /// Telemetry strip: system light, branch and path on the left; encoding and language on the right.
    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let file = self.active_file();
        let theme = cx.theme();
        let (muted, ring, fg) = (theme.muted_foreground, theme.ring, theme.foreground);
        let readout = |key: &'static str, value: String| {
            h_flex()
                .gap_1p5()
                .child(hud::label(key, muted))
                .child(div().text_color(fg).child(value))
        };
        StatusBar::new()
            .text_xs()
            .text_color(muted)
            .left(
                h_flex()
                    .gap_5()
                    .child(h_flex().gap_2().child(hud::light(ring)).child(hud::label("Sys online", ring)))
                    .when_some(self.branch.clone(), |this, branch| this.child(readout("Br", branch)))
                    .child(div().child(match file {
                        Some(file) => self.relative_path(file),
                        None => files::file_name(&self.root),
                    })),
            )
            .right(
                h_flex()
                    .gap_5()
                    .child(readout("Ver", env!("CARGO_PKG_VERSION").to_string()))
                    .when_some(file, |this, file| {
                        this.child(hud::label("Utf-8", muted))
                            .child(readout("Lang", files::language_for(&file.path).to_uppercase()))
                    }),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("workspace")
            .relative()
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::close_active))
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::toggle_settings))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::quick_open))
            .on_action(cx.listener(Self::command_palette))
            .child(self.render_title_bar(cx))
            .child(
                div().flex_1().min_h_0().child(if cx.global::<Settings>().show_sidebar {
                    h_resizable("workspace-split")
                        .child(resizable_panel().size(px(260.)).child(self.render_sidebar(cx)))
                        .child(self.render_main(cx))
                        .into_any_element()
                } else {
                    self.render_main(cx)
                }),
            )
            .child(self.render_status_bar(cx))
            .when_some(self.palette.as_ref(), |this, palette| {
                let theme = cx.theme();
                let (popover, ring) = (theme.popover, theme.ring);
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                        .child(
                            div()
                                .absolute()
                                .top(px(64.))
                                .left_0()
                                .w_full()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .w(px(600.))
                                        .relative()
                                        .bg(popover)
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(ring.opacity(0.35))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .child(self.render_palette(palette, cx))
                                        .child(hud::brackets(ring)),
                                ),
                        ),
                )
            })
    }
}
