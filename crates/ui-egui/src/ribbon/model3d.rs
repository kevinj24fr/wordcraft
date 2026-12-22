use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::menu::ribbon::{Gallery, GalleryFace, GalleryItem, RibbonGroup, RibbonRow};
use craft::ui::buttons::{Arrangement, Button};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::menu::MenuItem;
use craft::ui::primitives::textures::Revision;
use craft::ui::runtime::env::UnitKind;
use craft::ui::style::TypeRole;
use craft::ui::text::NumberField;
use egui::ColorImage;
use wordcraft_engine::cmd::model3d::{VIEWS, loaded, target};
use wordcraft_engine::model3d::{Loaded, Pose, file, pose};

use super::common::menu_button;
use super::shape::alt_text_group;
use super::{WordApp, json};
use crate::previews::picture_key;
use crate::undo_marks::apply_edits;

/// A view's tile: `model` turned `right` and `down` from the front.
fn view_image(model: &Loaded, from: &Pose, [right, down]: [f64; 2]) -> ColorImage {
    const SIDE: usize = 96;
    let mut p = from.clone();
    p.rot = [0.0; 3];
    p.turn_by(right, down);
    let mut out = ColorImage::filled([SIDE, SIDE], egui::Color32::TRANSPARENT);
    let drawn = p.size_to(model, 100.0).and_then(|(w, h)| p.sketch(model, w, h, SIDE as f64 - 8.0).ok());
    let Some(img) = drawn else { return out };
    let (x0, y0) = ((SIDE - (img.width() as usize).min(SIDE)) / 2, (SIDE - (img.height() as usize).min(SIDE)) / 2);
    for (x, y, p) in img.enumerate_pixels() {
        if let Some(px) = out.pixels.get_mut((y as usize + y0) * SIDE + x as usize + x0) {
            let [r, g, b, a] = p.0;
            *px = egui::Color32::from_rgba_unmultiplied(r, g, b, a);
        }
    }
    out
}

/// Fills the 3D Model tab: Reset, the gallery of views drawn from the model itself, its turn in
/// degrees and its alternative text.
pub(super) fn model_3d(row: &mut RibbonRow<'_>, app: &mut WordApp) {
    let Some((_, markup, (_, h))) = target(&app.session) else { return };
    row.group(RibbonGroup::new("model3d.adjust", tl!("Adjust"), IconId::new("model3d").into()), |ui| {
        let reset = Button::new(tl!("Reset 3D\nModel").to_string()).icon(IconId::new("resetGraphic")).arrangement(Arrangement::Stacked);
        menu_button(ui, reset, tl!("Reset 3D\nModel").to_string(), Some("model3d.reset"), |ui, _| {
            MenuItem::command(CommandRef::new("model3d.reset")).label(tl!("Reset 3D Model")).show(ui);
            MenuItem::command(CommandRef::with_params("model3d.reset", json!({"size": true}))).label(tl!("Reset 3D Model and Size")).show(ui);
        });
    });
    let now = pose(&markup, h);
    // A model whose file can't be read shows its picture, and can't be turned.
    if let (Ok(model), Some(now)) = (loaded(&app.session, &markup), &now) {
        row.group(RibbonGroup::new("model3d.views", tl!("3D Model Views"), IconId::new("model3d").into()), |ui| {
            let makers: Vec<Box<dyn Fn() -> ColorImage + '_>> =
                VIEWS.iter().map(|(.., turn)| Box::new(|| view_image(&model, now, *turn)) as Box<dyn Fn() -> ColorImage + '_>).collect();
            let of = (app.session.document_id(), file(&markup).map(str::to_string));
            // Another model can come to have the same name after an undo.
            let revision = Revision::of(&(model.triangles(), model.lo.map(f64::to_bits), model.hi.map(f64::to_bits)));
            let items: Vec<GalleryItem<'_, usize>> = VIEWS
                .iter()
                .zip(&makers)
                .enumerate()
                .map(|(i, ((id, name, _), make))| GalleryItem {
                    key: i,
                    label: tl!(name).into(),
                    face: GalleryFace::image(picture_key(&("model3d", id, &of)), revision, &**make),
                })
                .collect();
            let on = VIEWS.iter().position(|(.., [right, down])| {
                let mut view = now.clone();
                view.rot = [0.0; 3];
                view.turn_by(*right, *down);
                view.rot.iter().zip(now.rot).all(|(a, b)| (a - b).abs() < 0.01)
            });
            let out = Gallery::new(tl!("3D Model Views"), &items, on.as_ref()).tiles(5, 3).aspect(ThumbAspect::new(1, 1)).show(ui);
            if let Some((id, ..)) = out.picked.and_then(|i| VIEWS.get(i)) {
                let _ = app.run("model3d.view", json!({"view": id}));
            }
        });
        row.group(RibbonGroup::new("model3d.rotate", tl!("3D Rotation"), IconId::new("rotate").into()), |ui| {
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                for (axis, label, key, v) in
                    [("X", "X Rotation", "x", now.rot[0]), ("Y", "Y Rotation", "y", now.rot[1]), ("Z", "Z Rotation", "z", now.rot[2])]
                {
                    Row::new().show(ui, |ui, _| {
                        Text::new(axis).role(TypeRole::Caption).show(ui);
                        let mut deg = Some((v * 10.0).round() / 10.0);
                        let field = NumberField::new(tl!(label), Bind::bound(&mut deg)).unit_kind(UnitKind::Degrees).range(-360.0..=360.0);
                        let out = field.commit_decimals(1).show(ui);
                        apply_edits(app, out.edit.events, |app, v: Option<f64>| {
                            if let Some(v) = v {
                                let _ = app.run("model3d.rotate", json!({key: v}));
                            }
                        });
                    });
                }
            });
        });
    }
    alt_text_group(row);
}
