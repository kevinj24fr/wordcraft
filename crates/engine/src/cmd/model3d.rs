//! Insert › Illustrations › 3D Models, and the 3D Model tab: a model from a file, turned on the page.
//! See [`crate::model3d`].

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::graphic::Embedded;
use wordcraft_doc::para::{Float, Wrap};
use wordcraft_doc::{InlineObject, Pos};

use super::objects::{edit_obj, selected};
use crate::model3d::{self as m3, Loaded, Pose};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

/// Largest model file read, bytes.
const MAX_FILE: usize = 200 << 20;
/// The longer side of a new model's frame, points.
const SIZE: f64 = 216.0;

/// The views of the gallery, as the way to each from the front: degrees to the right, then down.
pub const VIEWS: &[(&str, &str, [f64; 2])] = &[
    ("front", "Front", [0.0, 0.0]),
    ("frontRight", "Above Front Right", [-35.0, 25.0]),
    ("right", "Right", [-90.0, 0.0]),
    ("backRight", "Above Back Right", [-145.0, 25.0]),
    ("back", "Back", [180.0, 0.0]),
    ("backLeft", "Above Back Left", [145.0, 25.0]),
    ("left", "Left", [90.0, 0.0]),
    ("frontLeft", "Above Front Left", [35.0, 25.0]),
    ("top", "Top", [0.0, 90.0]),
    ("bottom", "Bottom", [0.0, -90.0]),
];

pub fn specs() -> Vec<CommandSpec> {
    let selected_model = |s: &Session| target(s).is_none().then_some("select a 3D model first");
    vec![
        CommandSpec::new("insert.model3d", "3D Models", "Insert › Illustrations", insert)
            .params(r#"{"path"?: string, "data"?: base64 with "name": string (its extension names the format), "size"?: pt (the longer side), "alt"?: string}  (GLB, glTF, OBJ, STL, PLY, FBX or 3MF; without a file the app asks for one)"#),
        CommandSpec::new("model3d.rotate", "3D Rotation", "3D Model › Rotate", |s, v| {
            let angles = ["x", "y", "z"].map(|k| p::f32(v, k).filter(|a| a.is_finite()).map(f64::from));
            if angles.iter().all(Option::is_none) {
                return Err(CmdError::Params("give `x`, `y` or `z`, degrees".into()));
            }
            change(s, |pose, _| {
                for (rot, a) in pose.rot.iter_mut().zip(angles) {
                    *rot = a.unwrap_or(*rot);
                }
            })
        })
        .params(r#"{"x"?: degrees, "y"?: degrees, "z"?: degrees}  (the whole turn, about X, then Y, then Z; one left out stays)"#)
        .when(selected_model),
        CommandSpec::new("model3d.turn", "Turn 3D Model", "3D Model › Rotate", |s, v| {
            let by = |k: &str| p::f32(v, k).filter(|a| a.is_finite()).map_or(0.0, f64::from);
            let (right, down) = (by("right"), by("down"));
            change(s, |pose, _| pose.turn_by(right, down))
        })
        .params(r#"{"right"?: degrees, "down"?: degrees}  (from how it is turned now, as it is seen)"#)
        .when(selected_model),
        CommandSpec::new("model3d.view", "3D Model Views", "3D Model › 3D Model Views", |s, v| {
            let name = p::req_str(v, "view")?;
            let Some((.., [right, down])) = VIEWS.iter().find(|(id, ..)| *id == name) else {
                let all: Vec<&str> = VIEWS.iter().map(|v| v.0).collect();
                return Err(CmdError::Params(format!("`view` must be one of {}", all.join(", "))));
            };
            change(s, |pose, _| {
                pose.rot = [0.0; 3];
                pose.turn_by(*right, *down);
            })
        })
        .params(r#"{"view": "front|frontRight|right|backRight|back|backLeft|left|frontLeft|top|bottom"}"#)
        .when(selected_model),
        CommandSpec::new("model3d.reset", "Reset 3D Model", "3D Model › Adjust", |s, v| {
            let size = p::bool(v, "size").unwrap_or(false);
            change(s, move |pose, model| {
                pose.rot = [0.0; 3];
                if size {
                    pose.size_to(model, SIZE);
                }
            })
        })
        .params(r#"{"size"?: bool (its size too)}"#)
        .when(selected_model),
        CommandSpec::new("model3d.state", "3D Model State", "3D Model", |s, _| {
            let (_, model, (w, h)) = target(s).ok_or_else(none)?;
            let pose = m3::pose(&model, h).ok_or_else(|| CmdError::Failed("the 3D model's markup can't be read".into()))?;
            let [x, y, z] = pose.rot;
            Ok(json!({"x": x, "y": y, "z": z, "width": w, "height": h}))
        })
        .when(selected_model)
        .pure(),
    ]
}

fn none() -> CmdError {
    CmdError::Disabled("select a 3D model first".into())
}

/// The selected 3D model: where it is, its markup and its frame. One whose file is not in the
/// document (it was pasted from another one) is only its picture.
pub fn target(s: &Session) -> Option<(Pos, Arc<Embedded>, (f64, f64))> {
    match selected(s)? {
        (pos, InlineObject::Image { ole: Some(m), w, h, .. })
            if m.is_model_3d() && m3::file(&m).is_some_and(|f| s.doc.passthrough.contains_key(f)) =>
        {
            Some((pos, m, (f64::from(w), f64::from(h))))
        }
        _ => None,
    }
}

/// The file of model `m`, read.
pub fn loaded(s: &Session, m: &Embedded) -> Result<Arc<Loaded>, String> {
    let bytes = m3::file(m).and_then(|f| s.doc.passthrough.get(f)).ok_or("the 3D model's file is missing from the document")?;
    m3::load(bytes)
}

fn insert(s: &mut Session, v: &Value) -> CmdResult {
    let mut missing: Vec<String> = Vec::new();
    let glb = if let Some(data) = p::str(v, "data") {
        let bytes = super::insert::base64_decode(data).ok_or_else(|| CmdError::Params("bad base64 data".into()))?;
        check_size(bytes.len())?;
        m3::to_glb(p::str(v, "name").unwrap_or("model.glb"), bytes, &mut |name| {
            missing.push(file_name(name));
            None
        })
    } else if let Some(path) = p::str(v, "path") {
        let bytes = crate::io::read_file(path).map_err(CmdError::Failed)?;
        check_size(bytes.len())?;
        let name = std::path::Path::new(path).file_name().map_or_else(|| path.into(), |n| n.to_string_lossy());
        // Materials and textures are read from the model's own folder, and from nowhere else.
        let folder = crate::io::Beside::new(std::path::Path::new(path));
        m3::to_glb(&name, bytes, &mut |name| {
            let found = folder.load(name);
            if found.is_none() {
                missing.push(file_name(name));
            }
            found
        })
    } else {
        s.push_ui_request(json!({"open": "insertModel3d"}));
        return super::sel_result(s);
    };
    let glb = Arc::new(glb.map_err(CmdError::Failed)?);
    let model = m3::load(&glb).map_err(CmdError::Failed)?;
    let mut pose = Pose::fitted(model.lo, model.hi);
    let room = f64::from(s.room_at(&s.sel.ordered().0));
    let size = p::f32(v, "size").map_or(SIZE, |v| f64::from(v).clamp(4.0, 1584.0));
    let sized = pose.size_to(&model, size);
    let (w, h) = sized.filter(|(w, _)| *w > room).and_then(|(w, _)| pose.size_to(&model, size * room / w)).or(sized).ok_or_else(empty)?;
    let picture = pose.draw(&model, w, h).map_err(CmdError::Failed)?;
    let bytes = Arc::try_unwrap(glb).unwrap_or_else(|shared| shared.to_vec());
    let file = wordcraft_docx::add_embedded_part(&mut s.doc.passthrough, ("word/media/model3d", ".glb"), m3::CONTENT_TYPE, bytes)
        .ok_or_else(|| CmdError::Failed("the document holds too many objects".into()))?;
    let media = s.doc.add_media(picture, "png");
    let key = media.clone();
    let object = InlineObject::Image {
        media,
        w: w as f32,
        h: h as f32,
        alt: p::str(v, "alt").unwrap_or("3D model").to_string(),
        float: Float::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: Some(Arc::new(pose.embed(file, w, h))),
    };
    let props = s.typing_props();
    let at = super::delete_selection(s)?;
    let end = s.doc.insert_object(&at, object, &props)?;
    s.sel = Selection::caret(end);
    missing.sort();
    missing.dedup();
    if !missing.is_empty() {
        s.status = format!("The 3D model was inserted without files it names that weren't found: {}", missing.join(", "));
    }
    Ok(json!({"media": key, "width": w, "height": h, "triangles": model.triangles(), "missing": missing}))
}

/// The last part of a path as any system writes it.
fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

fn check_size(bytes: usize) -> Result<(), CmdError> {
    if bytes > MAX_FILE { Err(CmdError::Failed("the 3D model is larger than 200 MB".into())) } else { Ok(()) }
}

fn empty() -> CmdError {
    CmdError::Failed("nothing of the 3D model is in view".into())
}

/// Change how the selected model is placed, and draw it so: its frame follows its outline, around
/// the same middle.
fn change(s: &mut Session, f: impl Fn(&mut Pose, &Loaded)) -> CmdResult {
    let (pos, markup, (_, h)) = target(s).ok_or_else(none)?;
    let model = loaded(s, &markup).map_err(CmdError::Failed)?;
    let mut pose = m3::pose(&markup, h).ok_or_else(|| CmdError::Failed("the 3D model's markup can't be read".into()))?;
    f(&mut pose, &model);
    // Without a size of its own the view is as tall as the frame, which must stay then.
    let was = target(s).ok_or_else(none)?.2;
    let (w, h) = if pose.view_pt.is_some() { pose.frame(&model, h).ok_or_else(empty)? } else { was };
    let markup = Arc::new(m3::with_pose(&markup, &pose, w, h).ok_or_else(|| CmdError::Failed("the 3D model's markup can't be read".into()))?);
    let picture = pose.draw(&model, w, h).map_err(CmdError::Failed)?;
    let key = s.doc.add_media(picture, "png");
    edit_obj(s, &pos, |o| {
        if let InlineObject::Image { media, w: iw, h: ih, crop, float, ole, .. } = o {
            if float.wrap != Wrap::Inline {
                float.x -= (w as f32 - *iw) / 2.0;
                float.y -= (h as f32 - *ih) / 2.0;
            }
            (*media, *iw, *ih, *crop, *ole) = (key.clone(), w as f32, h as f32, [0.0; 4], Some(markup.clone()));
        }
    })?;
    let [x, y, z] = pose.rot;
    Ok(json!({"x": x, "y": y, "z": z, "width": w, "height": h}))
}

#[cfg(test)]
mod tests;
