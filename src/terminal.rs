//! Built-in terminal: a real shell in a PTY (alacritty_terminal does the PTY and the VT parsing),
//! drawn by GPUI one styled text run per color change.
//!
//! Idle cost is zero: the PTY reader thread wakes this view only when the shell prints, and the
//! cursor does not blink, so nothing redraws while nothing happens.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener, Notify, OnResize, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, Notifier};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

const LINE_HEIGHT: f32 = 1.35;
/// Prompt themes (powerlevel10k, starship) draw icons from Nerd Fonts; the first one installed
/// fills in the glyphs the main font lacks.
const ICON_FONTS: [&str; 4] = ["Symbols Nerd Font Mono", "UbuntuMono Nerd Font Mono", "Dank Mono Nerd Font", "MesloLGS NF"];
const PADDING: f32 = 8.;

/// Forwards terminal events from the PTY thread to the UI thread.
#[derive(Clone)]
struct Listener(smol::channel::Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        _ = self.0.try_send(event);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct GridSize {
    columns: usize,
    lines: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    notifier: Notifier,
    size: GridSize,
    cell: Size<Pixels>,
    focus: FocusHandle,
    exited: bool,
    _events: Task<()>,
}

pub enum TerminalEvent {
    Exited,
}

impl EventEmitter<TerminalEvent> for Terminal {}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A shell started in a PTY, before its view exists.
pub struct Shell {
    term: Arc<FairMutex<Term<Listener>>>,
    notifier: Notifier,
    grid: GridSize,
    events: smol::channel::Receiver<Event>,
}

impl Shell {
    /// Starts `$SHELL` in `cwd`. Fails when no PTY can be opened.
    pub fn start(cwd: PathBuf) -> anyhow::Result<Self> {
        let grid = GridSize { columns: 80, lines: 24 };
        let (tx, rx) = smol::channel::unbounded();
        let listener = Listener(tx);

        let options = tty::Options {
            working_directory: Some(cwd),
            env: HashMap::from([
                ("TERM".to_string(), "xterm-256color".to_string()),
                ("COLORTERM".to_string(), "truecolor".to_string()),
                ("TERM_PROGRAM".to_string(), "devspace".to_string()),
            ]),
            ..Default::default()
        };
        let window_size = WindowSize { num_lines: 24, num_cols: 80, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&options, window_size, 0)?;

        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &grid, listener.clone())));
        let event_loop = EventLoop::new(term.clone(), listener, pty, false, false)?;
        let notifier = Notifier(event_loop.channel());
        event_loop.spawn();
        Ok(Self { term, notifier, grid, events: rx })
    }
}

impl Terminal {
    pub fn new(shell: Shell, cx: &mut Context<Self>) -> Self {
        let Shell { term, notifier, grid, events: rx } = shell;
        let events = cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                // Coalesce a burst of output into one redraw.
                let mut events = vec![event];
                while let Ok(more) = rx.try_recv() {
                    events.push(more);
                }
                let alive = this.update(cx, |this, cx| {
                    for event in events {
                        this.handle_event(event, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        Self {
            term,
            notifier,
            size: grid,
            cell: size(px(8.), px(16.)),
            focus: cx.focus_handle(),
            exited: false,
            _events: events,
        }
    }

    pub fn exited(&self) -> bool {
        self.exited
    }

    fn handle_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::PtyWrite(text) => self.notifier.notify(text.into_bytes()),
            Event::ChildExit(_) | Event::Exit => {
                self.exited = true;
                cx.emit(TerminalEvent::Exited);
            }
            Event::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Event::TextAreaSizeRequest(format) => {
                let text = format(self.window_size());
                self.notifier.notify(text.into_bytes());
            }
            _ => {}
        }
    }

    fn window_size(&self) -> WindowSize {
        WindowSize {
            num_lines: self.size.lines as u16,
            num_cols: self.size.columns as u16,
            cell_width: f32::from(self.cell.width) as u16,
            cell_height: f32::from(self.cell.height) as u16,
        }
    }

    /// Fits the grid to the space the panel got. Called after layout; only acts on a change.
    fn fit(&mut self, bounds: Bounds<Pixels>, cell: Size<Pixels>, cx: &mut Context<Self>) {
        let width = f32::from(bounds.size.width) - PADDING * 2.;
        let height = f32::from(bounds.size.height) - PADDING * 2.;
        let size = GridSize {
            columns: ((width / f32::from(cell.width)).floor() as usize).max(2),
            lines: ((height / f32::from(cell.height)).floor() as usize).max(1),
        };
        if size == self.size && cell == self.cell {
            return;
        }
        self.size = size;
        self.cell = cell;
        self.term.lock().resize(size);
        self.notifier.on_resize(self.window_size());
        cx.notify();
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.notifier.notify(bytes);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let mods = keystroke.modifiers;
        // ⌘ shortcuts (and ⌃` for the panel itself) belong to the app.
        if mods.platform {
            if keystroke.key == "v" {
                self.paste(cx);
                cx.stop_propagation();
            }
            return;
        }
        if mods.control && keystroke.key == "`" {
            return;
        }
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        if let Some(bytes) = key_bytes(keystroke, app_cursor) {
            self.term.lock().scroll_display(Scroll::Bottom);
            self.write(bytes);
            cx.stop_propagation();
        }
    }

    fn paste(&self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.term.lock().mode().contains(TermMode::BRACKETED_PASTE) {
            self.write(format!("\x1b[200~{text}\x1b[201~").into_bytes());
        } else {
            self.write(text.into_bytes());
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lines = f32::from(event.delta.pixel_delta(self.cell.height).y) / f32::from(self.cell.height);
        let lines = lines.round() as i32;
        if lines != 0 {
            self.term.lock().scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    /// One `(text, runs)` per screen line.
    fn snapshot(&self, palette: &Palette, focused: bool) -> Vec<(String, Vec<(Range<usize>, HighlightStyle)>)> {
        let term = self.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let show_cursor = focused && content.mode.contains(TermMode::SHOW_CURSOR) && offset == 0;
        let cursor = content.cursor.point;
        let mut rows: Vec<(String, Vec<(Range<usize>, HighlightStyle)>)> =
            vec![(String::new(), Vec::new()); self.size.lines];

        for indexed in content.display_iter {
            let cell = indexed.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let row = (indexed.point.line.0 + offset) as usize;
            let Some((text, runs)) = rows.get_mut(row) else { continue };

            let mut fg = palette.resolve(cell.fg, content.colors, true);
            let mut bg = palette.resolve(cell.bg, content.colors, false);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if show_cursor && indexed.point == Point::new(Line(cursor.line.0), Column(cursor.column.0)) {
                bg = palette.cursor;
                fg = palette.background;
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.opacity(0.6);
            }
            let style = HighlightStyle {
                color: Some(fg),
                background_color: (bg != palette.background).then_some(bg),
                font_weight: cell.flags.contains(Flags::BOLD).then_some(FontWeight::BOLD),
                underline: cell.flags.contains(Flags::UNDERLINE).then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(fg),
                    wavy: false,
                }),
                ..Default::default()
            };

            let ch = if cell.flags.contains(Flags::HIDDEN) || cell.c == '\0' { ' ' } else { cell.c };
            let start = text.len();
            text.push(ch);
            let end = text.len();
            match runs.last_mut() {
                Some((range, last)) if *last == style && range.end == start => range.end = end,
                _ => runs.push((start..end, style)),
            }
        }
        rows
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = Palette::from_theme(cx);
        let font_size = theme.mono_font_size;
        let font = Font {
            family: theme.mono_font_family.clone(),
            fallbacks: Some(FontFallbacks::from_fonts(ICON_FONTS.iter().map(|f| f.to_string()).collect())),
            ..Font::default()
        };
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font);
        let cell_width = text_system.advance(font_id, font_size, 'm').map(|s| s.width).unwrap_or(px(8.));
        let cell = size(cell_width, (font_size * LINE_HEIGHT).round());

        let focused = self.focus.is_focused(window);
        let rows = self.snapshot(&palette, focused);
        let view = cx.entity();

        div()
            .id("terminal")
            .track_focus(&self.focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.focus.focus(window, cx);
                cx.notify();
            }))
            .relative()
            .size_full()
            .p(px(PADDING))
            .bg(palette.background)
            .font(font)
            .text_size(font_size)
            .line_height(cell.height)
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, _, cx| view.update(cx, |this, cx| this.fit(bounds, cell, cx)),
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(rows.into_iter().map(move |(text, runs)| {
                div()
                    .h(cell.height)
                    .whitespace_nowrap()
                    .child(StyledText::new(text).with_highlights(runs))
            }))
            .when(self.exited, |this| {
                this.child(
                    div()
                        .text_color(palette.muted)
                        .child("[process exited, press ⌃` twice to restart]"),
                )
            })
    }
}

/// Terminal colors from the active theme, so the shell matches the HUD.
struct Palette {
    ansi: [Hsla; 16],
    foreground: Hsla,
    background: Hsla,
    cursor: Hsla,
    muted: Hsla,
}

impl Palette {
    fn from_theme(cx: &App) -> Self {
        let t = cx.theme();
        let (red, green, yellow, blue, magenta, cyan) = (t.red, t.green, t.yellow, t.blue, t.magenta, t.cyan);
        let black = t.muted;
        let white = t.foreground.opacity(0.85);
        let bright = |c: Hsla| Hsla { l: (c.l + 0.12).min(0.92), ..c };
        Self {
            ansi: [
                black, red, green, yellow, blue, magenta, cyan, white,
                t.muted_foreground, bright(red), bright(green), bright(yellow), bright(blue),
                bright(magenta), bright(cyan), t.foreground,
            ],
            foreground: t.foreground,
            background: t.background,
            cursor: t.caret,
            muted: t.muted_foreground,
        }
    }

    fn resolve(&self, color: Color, overrides: &alacritty_terminal::term::color::Colors, foreground: bool) -> Hsla {
        match color {
            Color::Spec(rgb) => to_hsla(rgb),
            Color::Indexed(ix) => match overrides[ix as usize] {
                Some(rgb) => to_hsla(rgb),
                None => self.indexed(ix),
            },
            Color::Named(name) => match name {
                NamedColor::Foreground | NamedColor::BrightForeground => self.foreground,
                NamedColor::Background => self.background,
                NamedColor::Cursor => self.cursor,
                NamedColor::DimForeground => self.foreground.opacity(0.6),
                other => {
                    let ix = other as usize;
                    if ix < 16 {
                        self.ansi[ix]
                    } else if foreground {
                        self.foreground
                    } else {
                        self.background
                    }
                }
            },
        }
    }

    /// The xterm 256-color table past the 16 theme colors.
    fn indexed(&self, ix: u8) -> Hsla {
        match ix {
            0..=15 => self.ansi[ix as usize],
            16..=231 => {
                let i = ix - 16;
                let level = |v: u8| if v == 0 { 0 } else { v * 40 + 55 };
                to_hsla(Rgb { r: level(i / 36), g: level((i / 6) % 6), b: level(i % 6) })
            }
            _ => {
                let v = 8 + (ix - 232) * 10;
                to_hsla(Rgb { r: v, g: v, b: v })
            }
        }
    }
}

fn to_hsla(rgb: Rgb) -> Hsla {
    Rgba { r: rgb.r as f32 / 255., g: rgb.g as f32 / 255., b: rgb.b as f32 / 255., a: 1. }.into()
}

/// The bytes a key sends to the shell, as xterm does.
fn key_bytes(keystroke: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let mods = keystroke.modifiers;
    let arrow = |c: char| {
        if app_cursor { format!("\x1bO{c}") } else { format!("\x1b[{c}") }
    };
    let named = match keystroke.key.as_str() {
        "enter" => Some("\r".to_string()),
        "backspace" => Some(if mods.alt { "\x1b\x7f" } else { "\x7f" }.to_string()),
        "tab" => Some(if mods.shift { "\x1b[Z" } else { "\t" }.to_string()),
        "escape" => Some("\x1b".to_string()),
        "up" => Some(arrow('A')),
        "down" => Some(arrow('B')),
        "right" => Some(if mods.alt { "\x1bf".to_string() } else { arrow('C') }),
        "left" => Some(if mods.alt { "\x1bb".to_string() } else { arrow('D') }),
        "home" => Some("\x1b[H".to_string()),
        "end" => Some("\x1b[F".to_string()),
        "pageup" => Some("\x1b[5~".to_string()),
        "pagedown" => Some("\x1b[6~".to_string()),
        "delete" => Some("\x1b[3~".to_string()),
        "space" if mods.control => Some("\0".to_string()),
        _ => None,
    };
    if let Some(seq) = named {
        return Some(seq.into_bytes());
    }
    if mods.control {
        let key = keystroke.key.as_bytes();
        if key.len() == 1 && key[0].is_ascii_alphabetic() {
            return Some(vec![key[0].to_ascii_lowercase() & 0x1f]);
        }
        return match keystroke.key.as_str() {
            "[" => Some(vec![0x1b]),
            "\\" => Some(vec![0x1c]),
            "]" => Some(vec![0x1d]),
            _ => None,
        };
    }
    let text = keystroke.key_char.clone().or_else(|| {
        (keystroke.key == "space").then(|| " ".to_string())
    })?;
    if mods.alt {
        // Option as Meta: ESC + the key itself.
        let mut bytes = vec![0x1b];
        bytes.extend_from_slice(keystroke.key.as_bytes());
        return Some(bytes);
    }
    Some(text.into_bytes())
}
