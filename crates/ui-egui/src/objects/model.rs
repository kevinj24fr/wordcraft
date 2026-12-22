//! Turning a 3D model on the page: a handle in the middle of the selected one, dragged as if the
//! model were a ball under the pointer. While it is dragged a small drawing of the model takes its
//! place; the release turns it with one command (`model3d.turn`). The 3D Model tab has the same turn
//! as numbers and as views, for the keyboard.

use craft::behavior::{Input, Metrics, Sense};
use craft::pages::ui::PageBody;
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Props, Role};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::runtime::env::Label;
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::Pos2;
use std::cell::RefCell;
use std::sync::Arc;
use wordcraft_engine::cmd::model3d as cmd;
use wordcraft_engine::model3d::{Loaded, Pose};
use wordcraft_layout::DocLayout;
use wordcraft_layout::hit::ObjectHit;

use super::{Preview, active, placed};
use crate::WordApp;

/// The handle's radius on screen, points.
const RADIUS: f32 = 13.0;
/// The longest side a model is drawn at while it is turned, pixels.
const SKETCH: f64 = 420.0;

/// A model being turned.
pub(super) struct Orbit {
    model: Arc<Loaded>,
    /// How it was when the drag began, and is now.
    from: Pose,
    pose: Pose,
    /// Its frame's height then, points.
    height: f64,
    /// The turn so far, degrees.
    pub(super) right: f64,
    pub(super) down: f64,
    /// Degrees to a screen point of pointer travel.
    speed: f64,
    /// The frame now, points.
    pub(super) size: (f32, f32),
}

/// The selected 3D model and the middle of its frame on screen, when it has a turn handle.
pub(super) fn handle(app: &WordApp, layout: &DocLayout, body: &PageBody) -> Option<(ObjectHit, Pos2)> {
    cmd::target(&app.session)?;
    let (o, editing) = active(app, layout)?;
    let pp = placed(body, o.page).filter(|_| !editing)?;
    let r = super::screen_rect(pp, o.rect);
    // On a model hardly larger than the handle there would be nowhere left to move it by.
    (r.width().min(r.height()) > RADIUS * 3.0).then_some((o, r.center()))
}

/// The turn handle under the screen point `at`.
pub(super) fn at_handle(app: &WordApp, layout: &DocLayout, body: &PageBody, at: Pos2) -> Option<ObjectHit> {
    handle(app, layout, body).filter(|(_, c)| c.distance(at) <= RADIUS).map(|(o, _)| o)
}

impl Orbit {
    pub(super) fn start(app: &WordApp, body: &PageBody, o: &ObjectHit) -> Option<Orbit> {
        let (_, markup, (w, h)) = cmd::target(&app.session)?;
        let model = cmd::loaded(&app.session, &markup).ok()?;
        let from = wordcraft_engine::model3d::pose(&markup, h)?;
        let r = super::screen_rect(placed(body, o.page)?, o.rect);
        // From one edge to the other is half a turn.
        let speed = 180.0 / f64::from(r.width().max(r.height()).max(80.0));
        Some(Orbit { model, pose: from.clone(), from, height: h, right: 0.0, down: 0.0, speed, size: (w as f32, h as f32) })
    }

    /// The pointer is `by` from where it went down.
    pub(super) fn drag(&mut self, by: egui::Vec2) -> Option<Preview> {
        (self.right, self.down) = (f64::from(by.x) * self.speed, f64::from(by.y) * self.speed);
        self.pose = self.from.clone();
        self.pose.turn_by(self.right, self.down);
        let (w, h) = match self.pose.view_pt {
            Some(_) => self.pose.frame(&self.model, self.height)?,
            None => (f64::from(self.size.0), f64::from(self.size.1)),
        };
        let img = self.pose.sketch(&self.model, w, h, SKETCH).ok()?;
        self.size = (w as f32, h as f32);
        let image = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
        Some(Preview {
            #[cfg(test)]
            scale_bits: 0,
            image: Arc::new(image),
            texture: RefCell::new(None),
        })
    }
}

/// The turn handle: a ball with a line around its middle each way.
#[derive(Component, Props)]
#[component(canvas_control)]
pub(super) struct TurnHandle {
    #[common]
    common: Common,
    at: Pos2,
}

impl TurnHandle {
    pub(super) fn new(label: impl Into<Label>, at: Pos2) -> Self {
        TurnHandle { common: Common::new(), at }.label(label)
    }
}

/// The look of the turn handle: the overlay's colours.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
pub(super) struct TurnHandleStyle {
    #[style(metrics)]
    metrics: Metrics,
    edge: StyleColor,
    fill: StyleColor,
}

impl Component for TurnHandle {
    const ROLE: Role = Role::None;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const INPUT: Input = Input::Display;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = TurnHandleStyle;
    type Output = egui::Response;

    fn style(cx: &StyleCx<'_>, _: TurnHandleStyleKey) -> TurnHandleStyle {
        let colors = &cx.tokens.color.overlay;
        TurnHandleStyle { metrics: Metrics::new(), edge: cx.color(colors.handle_stroke), fill: cx.color(colors.handle_fill) }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> egui::Vec2 {
        egui::Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let style = &cx.style;
        let draw = ui.draw();
        let ball = PaintShape::Circle(self.at, RADIUS);
        draw.fill(&ball, style.fill);
        draw.stroke(&ball, StrokeWidth::Thin, style.edge);
        let ring = |flat: bool| {
            let points = (0..=24).map(|i| {
                let (s, c) = (i as f32 / 24.0 * std::f32::consts::TAU).sin_cos();
                let (x, y) = (c * RADIUS * 0.72, s * RADIUS * 0.28);
                self.at + if flat { egui::vec2(x, y) } else { egui::vec2(y, x) }
            });
            PaintShape::Path(points.collect())
        };
        for flat in [true, false] {
            draw.stroke(&ring(flat), StrokeWidth::Thin, style.edge);
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> egui::Response {
        cx.response.clone()
    }
}
