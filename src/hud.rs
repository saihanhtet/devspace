//! Holographic HUD chrome: corner brackets, telemetry labels and the reticle.
//! All static: nothing animates, so an idle window draws nothing.

use gpui_kit::*;

const TICK: f32 = 10.;

/// Corner brackets laid over a `.relative()` parent, in place of a full border.
pub fn brackets(color: Hsla) -> impl IntoElement {
    let corner = || div().absolute().size(px(TICK)).border_color(color);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(corner().top_0().left_0().border_t_1().border_l_1())
        .child(corner().top_0().right_0().border_t_1().border_r_1())
        .child(corner().bottom_0().left_0().border_b_1().border_l_1())
        .child(corner().bottom_0().right_0().border_b_1().border_r_1())
}

/// A small uppercase readout label, like `EXPLORER` or `SYS ONLINE`.
pub fn label(text: impl AsRef<str>, color: Hsla) -> Div {
    div().text_xs().text_color(color).child(text.as_ref().to_uppercase())
}

/// A keycap for a shortcut like `⌘S` or `⌘K ⌘T`.
pub fn keycap(key: &'static str, line: Hsla, fg: Hsla) -> Div {
    div()
        .min_w(px(32.))
        .px_1()
        .flex()
        .justify_center()
        .rounded(px(2.))
        .border_1()
        .border_color(line)
        .text_color(fg)
        .child(key)
}

/// A small filled status light.
pub fn light(color: Hsla) -> Div {
    div().size(px(6.)).rounded_full().bg(color)
}

/// Concentric rings with compass ticks around `center`; the inner ring carries a soft glow.
pub fn reticle(color: Hsla, center: impl IntoElement) -> impl IntoElement {
    const SIZE: f32 = 320.;
    let ring = |size: f32, alpha: f32| {
        let inset = px((SIZE - size) / 2.);
        div()
            .absolute()
            .top(inset)
            .left(inset)
            .size(px(size))
            .rounded_full()
            .border_1()
            .border_color(color.opacity(alpha))
    };
    let tick = |horizontal: bool| {
        let (w, h) = if horizontal { (14., 1.) } else { (1., 14.) };
        div().absolute().w(px(w)).h(px(h)).bg(color.opacity(0.6))
    };
    let mid = px(SIZE / 2.);

    div()
        .relative()
        .size(px(SIZE))
        .flex()
        .items_center()
        .justify_center()
        .child(ring(SIZE, 0.10))
        .child(ring(256., 0.18).border_dashed())
        .child(ring(200., 0.35).shadow(vec![BoxShadow {
            color: color.opacity(0.25),
            offset: point(px(0.), px(0.)),
            blur_radius: px(28.),
            spread_radius: px(0.),
            inset: false,
        }]))
        .child(tick(false).top_0().left(mid))
        .child(tick(false).bottom_0().left(mid))
        .child(tick(true).left_0().top(mid))
        .child(tick(true).right_0().top(mid))
        .child(center)
}
