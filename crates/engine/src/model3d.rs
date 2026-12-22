//! 3D models (Insert › Illustrations › 3D Models).
//!
//! A model in a document is a picture of it ([`wordcraft_doc::InlineObject::Image`]) that holds the
//! model as its embedded object: Office's `am3d:model3d` markup ([MS-ODRAWXML] 2.31), which says how
//! the model is placed, seen and lit, and the model's file, a glTF binary. So everything that shows,
//! prints or exports a picture shows the model as it was last turned, and turning it draws the
//! picture anew ([`draw`]).
//!
//! The scene is right-handed, in metres, with Y up and the viewer looking along −Z. A model is scaled
//! to metres, moved to the middle, scaled, turned about X, then Y, then Z (fixed axes), and moved.
//! How Office places a model it inserts, and what its lengths, its view and its lights mean, was
//! measured for DeckCraft in storytold/deckcraft#743.

use std::sync::Arc;

use craft_xml::{El, Node};
use wordcraft_doc::graphic::{Embedded, EmbeddedRef};

mod scene;

pub use scene::{Loaded, load, to_glb};

pub type Vec3 = [f64; 3];
type Mat3 = [Vec3; 3];

const NS: &str = "http://schemas.microsoft.com/office/drawing/2017/model3d";
const REL: &str = "http://schemas.microsoft.com/office/2017/06/relationships/model3d";
/// The content type of a model's part.
pub const CONTENT_TYPE: &str = "model/gltf.binary";
/// Lengths in the scene are in 36 millionths of a metre.
const PER_METRE: f64 = 36_000_000.0;
const PER_DEGREE: f64 = 60_000.0;
const PER_POINT: f64 = 12_700.0;
/// The field of view a model is inserted with, degrees from top to bottom.
const FOV: f64 = 45.0;
/// Most lights of a file that are used.
const MAX_LIGHTS: usize = 16;

/// How a model is placed and seen.
#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    /// Model units to metres.
    unit: f64,
    /// Moves the model's middle to the origin, metres.
    pre: Vec3,
    scale: Vec3,
    /// Degrees about X, then Y, then Z, each from 0 up to 360.
    pub rot: Vec3,
    post: Vec3,
    eye: Vec3,
    target: Vec3,
    up: Vec3,
    view: View,
    /// The height on the page the whole view takes, points; the frame shows the middle of it.
    /// `None`: the view is as tall as the frame.
    pub view_pt: Option<f64>,
    lights: Vec<Light>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    /// Degrees from top to bottom.
    Perspective(f64),
    /// The height seen, metres.
    Parallel(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Light {
    Ambient([f64; 3]),
    Point { at: Vec3, color: [f64; 3] },
    Parallel { along: Vec3, color: [f64; 3] },
    Spot { at: Vec3, along: Vec3, half_angle: f64, color: [f64; 3] },
}

/// Soft light from everywhere, a key light above to the right, a weaker one from the left and one
/// from behind.
fn own_lights() -> Vec<Light> {
    vec![
        Light::Ambient([0.2; 3]),
        Light::Point { at: [1.3, 1.9, 2.1], color: [8.2, 8.0, 7.6] },
        Light::Point { at: [-2.1, 0.7, 1.5], color: [2.4, 2.7, 3.1] },
        Light::Point { at: [0.4, 1.7, -2.5], color: [2.5; 3] },
    ]
}

fn finite(v: f64, or: f64) -> f64 {
    if v.is_finite() { v } else { or }
}

/// `v` as an angle from 0 up to 360 degrees.
fn turn(v: f64) -> f64 {
    let r = finite(v, 0.0).rem_euclid(360.0);
    // A hair under 0 comes out as 360, and as −0.
    if r >= 360.0 || r == 0.0 { 0.0 } else { r }
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn unit(a: Vec3) -> Option<Vec3> {
    let l = dot(a, a).sqrt();
    (l.is_finite() && l > 1e-12).then(|| a.map(|v| v / l))
}

fn apply(m: &Mat3, v: Vec3) -> Vec3 {
    m.map(|row| dot(row, v))
}

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let [x, y, z] = [0, 1, 2].map(|c| apply(a, b.map(|row| row.get(c).copied().unwrap_or(0.0))));
    [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]]
}

fn about_x(deg: f64) -> Mat3 {
    let (s, c) = deg.to_radians().sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

fn about_y(deg: f64) -> Mat3 {
    let (s, c) = deg.to_radians().sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn about_z(deg: f64) -> Mat3 {
    let (s, c) = deg.to_radians().sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// The turn about X, then Y, then Z by the angles `rot`.
fn rotation(rot: Vec3) -> Mat3 {
    mul(&about_z(rot[2]), &mul(&about_y(rot[1]), &about_x(rot[0])))
}

/// The angles of a turn, the way [`rotation`] takes them.
fn angles(m: &Mat3) -> Vec3 {
    let y = (-m[2][0]).clamp(-1.0, 1.0).asin();
    let (x, z) = if m[2][0].abs() < 1.0 - 1e-9 {
        (m[2][1].atan2(m[2][2]), m[1][0].atan2(m[0][0]))
    } else {
        // Looking along Y the other two turn about one line: all of it is given to X.
        ((-m[1][2]).atan2(m[1][1]), 0.0)
    };
    [x, y, z].map(|r| turn((r.to_degrees() * 1e6).round() / 1e6))
}

impl Pose {
    /// A model whose points lie between `lo` and `hi`, as Office inserts one: its longest side a
    /// metre, its middle at the origin, seen from the front from where the ball around it just
    /// fills the view.
    pub fn fitted(lo: Vec3, hi: Vec3) -> Pose {
        let size = [0, 1, 2].map(|k: usize| match (lo.get(k), hi.get(k)) {
            (Some(l), Some(h)) => finite(h - l, 0.0).abs(),
            _ => 0.0,
        });
        let longest = size.iter().copied().fold(0.0, f64::max);
        let unit = if longest > 1e-12 { finite(1.0 / longest, 1.0) } else { 1.0 };
        let radius = dot(size, size).sqrt() * unit / 2.0;
        let radius = if radius > 1e-9 { radius } else { 0.5 };
        let middle = [lo[0] + hi[0], lo[1] + hi[1], lo[2] + hi[2]];
        Pose {
            unit,
            pre: middle.map(|m| finite(-m / 2.0 * unit, 0.0) + 0.0),
            scale: [1.0; 3],
            rot: [0.0; 3],
            post: [0.0; 3],
            eye: [0.0, 0.0, radius / (FOV / 2.0).to_radians().sin()],
            target: [0.0; 3],
            up: [0.0, 1.0, 0.0],
            view: View::Perspective(FOV),
            view_pt: None,
            lights: own_lights(),
        }
    }

    /// Turn the model on the page: `right` degrees to the right and `down` degrees down, as it is
    /// seen, whatever its turn is now.
    pub fn turn_by(&mut self, right: f64, down: f64) {
        let [r, d] = [right, down].map(|v| finite(v, 0.0));
        self.rot = angles(&mul(&about_x(d), &mul(&about_y(r), &rotation(self.rot))));
    }

    /// A point of the model, in the scene.
    fn place(&self, turned: &Mat3, p: Vec3) -> Vec3 {
        let scaled = [0, 1, 2].map(|k: usize| {
            let at = |v: &Vec3, or: f64| v.get(k).copied().unwrap_or(or);
            (at(&p, 0.0) * self.unit + at(&self.pre, 0.0)) * at(&self.scale, 1.0)
        });
        let [x, y, z] = apply(turned, scaled);
        [x + self.post[0], y + self.post[1], z + self.post[2]]
    }

    /// Right, up and forward as the viewer has them.
    fn axes(&self) -> Option<Mat3> {
        let forward = unit(sub(self.target, self.eye))?;
        let right =
            unit(cross(forward, self.up)).or_else(|| unit(cross(forward, [0.0, 1.0, 0.0]))).or_else(|| unit(cross(forward, [1.0, 0.0, 0.0])))?;
        Some([right, cross(right, forward), forward])
    }

    /// Points on the page to a step of 1 across at distance 1 (in a parallel view, to a metre), in a
    /// frame `h` points tall.
    fn reach(&self, h: f64) -> f64 {
        let tall = self.view_pt.unwrap_or(h);
        match self.view {
            View::Perspective(fov) => tall / 2.0 / (fov / 2.0).to_radians().tan(),
            View::Parallel(height) => tall / height,
        }
    }

    /// The frame that just holds the model as it is turned, its middle staying where it is and its
    /// size on the page as it is in a frame `h` points tall. `None` when nothing of it is in view.
    pub fn frame(&self, model: &Loaded, h: f64) -> Option<(f64, f64)> {
        let axes = self.axes()?;
        let turned = rotation(self.rot);
        let (mut x, mut y) = (0.0f64, 0.0f64);
        for p in model.outline() {
            let [px, py, pz] = apply(&axes, sub(self.place(&turned, p), self.eye));
            let away = if matches!(self.view, View::Parallel(_)) { 1.0 } else { pz };
            if away > 1e-6 {
                x = x.max((px / away).abs());
                y = y.max((py / away).abs());
            }
        }
        let k = 2.0 * self.reach(h);
        // A flat model seen from its edge still has a frame to take hold of.
        let least = (x.max(y) * k / 50.0).max(1.0);
        let (w, h) = ((x * k).max(least), (y * k).max(least));
        (x.max(y) > 0.0 && w.is_finite() && h.is_finite()).then_some((w, h))
    }

    /// Make the model `size` points along the longer side of its frame; returns the frame.
    pub fn size_to(&mut self, model: &Loaded, size: f64) -> Option<(f64, f64)> {
        self.view_pt = Some(1000.0);
        let (w, h) = self.frame(model, 0.0)?;
        let k = size / w.max(h);
        self.view_pt = Some(1000.0 * k);
        Some((w * k, h * k))
    }

    /// The picture of the model in a frame `w` × `h` points, as a PNG.
    pub fn draw(&self, model: &Loaded, w: f64, h: f64) -> Result<Vec<u8>, String> {
        scene::draw(self, model, w, h)
    }

    /// The same, small and quick, for while it is being turned: `side` pixels along the longer side.
    pub fn sketch(&self, model: &Loaded, w: f64, h: f64, side: f64) -> Result<image::RgbaImage, String> {
        scene::render(self, model, (w, h), side, 1)
    }

    // ---- markup ----

    /// Read how `el`, an `am3d:model3d`, places its model in a frame `h` points tall now.
    fn read(el: &El, h: f64) -> Pose {
        let trans = el.child("am3d:trans");
        let of = |name: &str| trans.and_then(|t| t.child(name));
        let camera = el.child("am3d:camera");
        let see = |name: &str| camera.and_then(|c| c.child(name));
        let scale = of("am3d:scale");
        let side = |name: &str| ratio(scale.and_then(|s| s.child(name)), 1.0);
        let rot = of("am3d:rot");
        let angle = |k: &str| turn(rot.and_then(|r| number(r, k)).unwrap_or(0.0) / PER_DEGREE);
        let up = vector(see("am3d:up"), ["dx", "dy", "dz"]);
        let view = match see("am3d:orthographic") {
            Some(o) => View::Parallel((number(o, "size").unwrap_or(PER_METRE) / PER_METRE).abs().clamp(1e-6, 1e9)),
            None => {
                View::Perspective((see("am3d:perspective").and_then(|p| number(p, "fov")).unwrap_or(FOV * PER_DEGREE) / PER_DEGREE).clamp(0.1, 179.0))
            }
        };
        // The view's size is for the frame the markup gives; a resized object's view grew with it.
        let was = frame_of(el).and_then(|e| number(e, "cy")).map(|v| v / PER_POINT).filter(|v| *v > 0.0);
        let grown = was.map_or(1.0, |was| h / was);
        let view_pt =
            el.child("am3d:objViewport").and_then(|v| number(v, "viewportSz")).map(|v| v / PER_POINT * grown).filter(|v| v.is_finite() && *v > 0.0);
        Pose {
            unit: ratio(of("am3d:meterPerModelUnit"), 1.0),
            pre: vector(of("am3d:preTrans"), ["dx", "dy", "dz"]),
            scale: [side("am3d:sx"), side("am3d:sy"), side("am3d:sz")],
            rot: [angle("ax"), angle("ay"), angle("az")],
            post: vector(of("am3d:postTrans"), ["dx", "dy", "dz"]),
            eye: vector(see("am3d:pos"), ["x", "y", "z"]),
            target: vector(see("am3d:lookAt"), ["x", "y", "z"]),
            up: if up == [0.0; 3] { [0.0, 1.0, 0.0] } else { up },
            view,
            view_pt,
            lights: el.elements().filter_map(read_light).take(MAX_LIGHTS).collect(),
        }
    }

    /// The markup of a new model with this pose in a frame `w` × `h` points, its file being the
    /// part `file`.
    pub fn embed(&self, file: String, w: f64, h: f64) -> Embedded {
        let e = |name: &str| El::new(format!("am3d:{name}"));
        let point = |name: &str, v: Vec3| e(name).with_attr("x", length(v[0])).with_attr("y", length(v[1])).with_attr("z", length(v[2]));
        let along = |name: &str, v: Vec3| e(name).with_attr("dx", length(v[0])).with_attr("dy", length(v[1])).with_attr("dz", length(v[2]));
        let part = |name: &str, v: f64| e(name).with_attr("n", millionths(v)).with_attr("d", 1_000_000);
        let color = |c: [f64; 3], k: f64| {
            let [r, g, b] = c.map(|v| (v / k * 100_000.0).round() as i64);
            e("clr").with_child(El::new("a:scrgbClr").with_attr("r", r).with_attr("g", g).with_attr("b", b))
        };
        let lens = match self.view {
            View::Perspective(fov) => e("perspective").with_attr("fov", (fov * PER_DEGREE).round() as i64),
            View::Parallel(height) => e("orthographic").with_attr("size", length(height)),
        };
        let mut el = e("model3d")
            .with_attr("xmlns:am3d", NS)
            .with_attr("xmlns:a", "http://schemas.openxmlformats.org/drawingml/2006/main")
            .with_attr("xmlns:r", "http://schemas.openxmlformats.org/officeDocument/2006/relationships")
            .with_attr("r:embed", "rId1")
            .with_child(
                e("spPr")
                    .with_child(
                        El::new("a:xfrm")
                            .with_child(El::new("a:off").with_attr("x", 0).with_attr("y", 0))
                            .with_child(El::new("a:ext").with_attr("cx", on_page(w)).with_attr("cy", on_page(h))),
                    )
                    .with_child(El::new("a:prstGeom").with_attr("prst", "rect").with_child(El::new("a:avLst"))),
            )
            .with_child(
                e("camera")
                    .with_child(point("pos", self.eye))
                    .with_child(along("up", self.up))
                    .with_child(point("lookAt", self.target))
                    .with_child(lens),
            )
            .with_child(
                e("trans")
                    .with_child(part("meterPerModelUnit", self.unit))
                    .with_child(along("preTrans", self.pre))
                    .with_child(
                        e("scale").with_child(part("sx", self.scale[0])).with_child(part("sy", self.scale[1])).with_child(part("sz", self.scale[2])),
                    )
                    .with_child(rot_el(self.rot))
                    .with_child(along("postTrans", self.post)),
            );
        if let Some(view) = self.view_pt {
            el.push(e("objViewport").with_attr("viewportSz", on_page(view)));
        }
        for light in &self.lights {
            // A colour goes up to 1; how strong the light is stands beside it.
            let strongest = |c: [f64; 3]| c.iter().copied().fold(1e-6, f64::max);
            match *light {
                Light::Ambient(c) => el.push(e("ambientLight").with_child(color(c, strongest(c))).with_child(part("illuminance", strongest(c)))),
                Light::Point { at, color: c } => {
                    el.push(
                        e("ptLight")
                            .with_attr("rad", 0)
                            .with_child(color(c, strongest(c)))
                            .with_child(part("intensity", strongest(c)))
                            .with_child(point("pos", at)),
                    );
                }
                // Only a file has these, and its markup is kept.
                Light::Parallel { .. } | Light::Spot { .. } => {}
            }
        }
        Embedded { xml: el.to_xml(), refs: vec![EmbeddedRef { id: "rId1".into(), kind: REL.into(), target: file, external: false }] }
    }
}

/// How the model `m` is placed, in a frame `h` points tall now.
pub fn pose(m: &Embedded, h: f64) -> Option<Pose> {
    let el = craft_xml::parse(m.xml.as_bytes()).ok()?;
    (el.name == "am3d:model3d").then(|| Pose::read(&el, h))
}

/// The part that holds the file of the model `m`.
pub fn file(m: &Embedded) -> Option<&str> {
    m.refs.iter().find(|r| !r.external && r.kind.ends_with("/model3d")).map(|r| r.target.trim_start_matches('/'))
}

/// `m` with its turn, its view and its frame (`w` × `h` points) those of `pose`; all else it says
/// stays as it is. The picture it had was of the old turn, so it is left out: a program that knows
/// models draws its own.
pub fn with_pose(m: &Embedded, pose: &Pose, w: f64, h: f64) -> Option<Embedded> {
    let mut el = craft_xml::parse(m.xml.as_bytes()).ok()?;
    el.children.retain(|n| !matches!(n, Node::El(e) if e.name == "am3d:raster"));
    if let Some(ext) = el.child_mut("am3d:spPr").and_then(|s| s.child_mut("a:xfrm")).and_then(|x| x.child_mut("a:ext")) {
        ext.set_attr("cx", on_page(w));
        ext.set_attr("cy", on_page(h));
    }
    let turned = rot_el(pose.rot);
    match el.child_mut("am3d:trans") {
        Some(trans) => match trans.child_mut("am3d:rot") {
            Some(rot) => *rot = turned,
            None => {
                let last = trans.children.iter().position(|n| matches!(n, Node::El(e) if e.name == "am3d:postTrans")).unwrap_or(trans.children.len());
                trans.children.insert(last, Node::El(turned));
            }
        },
        None => {
            let after = el.children.iter().position(|n| matches!(n, Node::El(e) if e.name == "am3d:camera")).map_or(0, |i| i + 1);
            el.children.insert(after, Node::El(El::new("am3d:trans").with_child(turned)));
        }
    }
    if let (Some(view), Some(port)) = (pose.view_pt, el.child_mut("am3d:objViewport")) {
        port.set_attr("viewportSz", on_page(view));
    }
    Some(Embedded { xml: el.to_xml(), refs: m.refs.clone() })
}

fn rot_el(rot: Vec3) -> El {
    let mut el = El::new("am3d:rot");
    for (k, v) in ["ax", "ay", "az"].into_iter().zip(rot) {
        let v = (turn(v) * PER_DEGREE).round() as i64;
        if v != 0 {
            el.set_attr(k, v.min(21_599_999));
        }
    }
    el
}

fn frame_of(el: &El) -> Option<&El> {
    el.child("am3d:spPr")?.child("a:xfrm")?.child("a:ext")
}

fn number(e: &El, k: &str) -> Option<f64> {
    e.attr(k)?.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Metres, from the attributes `keys`.
fn vector(e: Option<&El>, keys: [&str; 3]) -> Vec3 {
    keys.map(|k| e.and_then(|e| number(e, k)).map_or(0.0, |v| (v / PER_METRE).clamp(-1e9, 1e9)))
}

fn ratio(e: Option<&El>, or: f64) -> f64 {
    let v = e.and_then(|e| Some(number(e, "n")? / number(e, "d")?)).unwrap_or(or);
    if v.is_finite() { v.clamp(-1e12, 1e12) } else { or }
}

fn length(metres: f64) -> i64 {
    finite(metres * PER_METRE, 0.0).round().clamp(-1e15, 1e15) as i64
}

fn on_page(points: f64) -> i64 {
    finite(points * PER_POINT, 1.0).round().clamp(1.0, 1e12) as i64
}

fn millionths(v: f64) -> i64 {
    (finite(v, 1.0) * 1e6).round().clamp(1.0, 1e15) as i64
}

/// A light of a file, its colour times its strength.
fn read_light(e: &El) -> Option<Light> {
    let strength = ratio(e.child("am3d:intensity").or_else(|| e.child("am3d:illuminance")), 1.0).clamp(0.0, 1e6);
    let color = e.child("am3d:clr").and_then(|c| c.elements().next()).map_or([1.0; 3], |c| match c.local() {
        "scrgbClr" => ["r", "g", "b"].map(|k| (number(c, k).unwrap_or(100_000.0) / 100_000.0).clamp(0.0, 100.0)),
        "srgbClr" => {
            let v = c.attr("val").and_then(wordcraft_doc::Rgb::parse).unwrap_or(wordcraft_doc::Rgb(255, 255, 255));
            [v.0, v.1, v.2].map(|b| f64::from(craft_raster3d::srgb_to_linear(f32::from(b) / 255.0)))
        }
        _ => [1.0; 3],
    });
    let color = color.map(|c| c * strength);
    let at = vector(e.elements().find(|c| c.attr("x").is_some()), ["x", "y", "z"]);
    let along = || unit(vector(e.elements().find(|c| c.attr("dx").is_some()), ["dx", "dy", "dz"]));
    Some(match e.local() {
        "ambientLight" => Light::Ambient(color),
        "ptLight" => Light::Point { at, color },
        "dirLight" => Light::Parallel { along: along()?, color },
        "spotLight" => {
            let angle = e.elements().find(|c| c.local().contains("ngle")).and_then(|c| number(c, "val")).map_or(30.0, |v| v / PER_DEGREE);
            Light::Spot { at, along: along()?, half_angle: angle.clamp(1.0, 89.0), color }
        }
        _ => return None,
    })
}

/// Draw the models of a document just opened that came without a picture. One that can't be read is
/// left as it is, shown as a missing picture.
pub(crate) fn draw_missing(doc: &mut wordcraft_doc::Document) {
    use wordcraft_doc::InlineObject;
    /// Most models drawn while a file opens.
    const MOST: usize = 64;
    let bare = |o: &InlineObject| matches!(o, InlineObject::Image { media, ole: Some(m), .. } if media.is_empty() && m.is_model_3d());
    let mut left = MOST;
    let mut blocks = std::mem::take(&mut doc.body);
    for b in &mut blocks {
        // Looked at first: a paragraph shared with nothing else is copied only to change it.
        let mut any = false;
        crate::cmd::tools::for_each_para(std::slice::from_ref(b), |p| any |= p.objects.iter().any(&bare));
        if !any {
            continue;
        }
        crate::cmd::paste::each_para(Arc::make_mut(b), 0, &mut |p| {
            for o in p.objects.iter_mut().filter(|o| bare(o)) {
                let InlineObject::Image { media, w, h, ole: Some(m), .. } = o else { continue };
                let Some(rest) = left.checked_sub(1) else { return };
                left = rest;
                let (w, h) = (f64::from(*w), f64::from(*h));
                let bytes = file(m).and_then(|f| doc.passthrough.get(f)).cloned();
                let drawn = bytes
                    .ok_or_else(|| "its file is missing".to_string())
                    .and_then(|b| load(&b))
                    .and_then(|model| pose(m, h).ok_or("its markup can't be read")?.draw(&model, w, h));
                match drawn {
                    Ok(png) => *media = doc.add_media(png, "png"),
                    Err(e) => log::warn!("a 3D model can't be drawn: {e}"),
                }
            }
        });
    }
    doc.body = blocks;
}

#[cfg(test)]
mod tests;
