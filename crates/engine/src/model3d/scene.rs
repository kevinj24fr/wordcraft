//! The file of a 3D model: read into triangles once, turned into a glTF binary when it is another
//! format, and drawn.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use craft_mesh::{AlphaMode, Limits, Mat4, Scene, Wrap};
use craft_raster3d as r3;

use super::{Light, Mat3, Pose, Vec3, View, apply, dot, rotation, sub, unit};

/// Longest side of a texture as it is drawn from, pixels.
const MAX_TEXTURE: u32 = 1024;
/// Most texels of a model's textures together.
const MAX_TEXELS: usize = 24 << 20;
/// The picture of a model: pixels to a point, and the bounds of its longer side.
const PIXELS_PER_POINT: f64 = 4.0;
const LEAST_SIDE: f64 = 1000.0;
const MOST_SIDE: f64 = 2000.0;

/// What a file may hold.
fn limits() -> Limits {
    Limits {
        max_vertices: 4_000_000,
        max_triangles: 4_000_000,
        max_materials: 4096,
        max_meshes: 20_000,
        max_parts: 20_000,
        max_nodes: 20_000,
        max_data_bytes: 256 << 20,
        ..Limits::default()
    }
}

/// A model ready to draw, in its own units.
#[derive(Debug)]
pub struct Loaded {
    points: Vec<Point>,
    /// Triangles of solid surfaces, then `see_through` ones.
    solid: Vec<[u32; 3]>,
    see_through: Vec<[u32; 3]>,
    materials: Vec<r3::Material>,
    textures: Vec<r3::TexInfo>,
    texels: Vec<[f32; 4]>,
    pub lo: Vec3,
    pub hi: Vec3,
    /// Points no other lies beyond, in many directions: what the model's outline is made of.
    outer: Vec<Vec3>,
}

#[derive(Clone, Copy, Debug)]
struct Point {
    at: Vec3,
    normal: Vec3,
    uv: [f32; 2],
    /// With the side the bitangent is on.
    tangent: [f64; 4],
    material: u32,
}

impl Loaded {
    /// Points whose outline is the model's, however it is turned.
    pub fn outline(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.outer.iter().copied()
    }

    pub fn triangles(&self) -> usize {
        self.solid.len() + self.see_through.len()
    }
}

type Kept = (Weak<Vec<u8>>, Arc<Loaded>);
/// The models drawn last. Turning one draws it many times.
static LOADED: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The model in `bytes`, a glTF binary.
pub fn load(bytes: &Arc<Vec<u8>>) -> Result<Arc<Loaded>, String> {
    /// Models kept; each can be large.
    const KEEP: usize = 4;
    let lock = || LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    let found = lock().iter().find(|(b, _)| b.upgrade().is_some_and(|b| Arc::ptr_eq(&b, bytes))).map(|(_, m)| m.clone());
    if let Some(m) = found {
        return Ok(m);
    }
    let scene = craft_mesh::gltf::read(bytes, &limits(), &mut craft_mesh::no_external).map_err(|e| format!("the 3D model can't be read: {e}"))?;
    let model = Arc::new(prepare(&scene)?);
    let mut kept = lock();
    kept.retain(|(b, _)| b.strong_count() > 0);
    if kept.len() >= KEEP {
        kept.remove(0);
    }
    kept.push((Arc::downgrade(bytes), model.clone()));
    Ok(model)
}

/// The file `bytes`, named `name`, as a glTF binary: what documents keep. `beside` gives the files
/// it names (materials, textures), or `None`.
pub fn to_glb(name: &str, bytes: Vec<u8>, beside: craft_mesh::Resolver) -> Result<Vec<u8>, String> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let limits = limits();
    let cant = |e: craft_mesh::Error| format!("{name}: {e}");
    // Up is Z in the formats of printing and scanning, and Y here.
    const Z_UP: Mat4 = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    let (mut scene, stand) = if craft_mesh::gltf::is_glb(&bytes) {
        let mut outside = false;
        let scene = craft_mesh::gltf::read(&bytes, &limits, &mut |uri| {
            outside = true;
            beside(uri)
        })
        .map_err(cant)?;
        if !outside {
            return Ok(bytes);
        }
        (scene, None)
    } else {
        match ext.as_str() {
            "gltf" => (craft_mesh::gltf::read(&bytes, &limits, beside).map_err(cant)?, None),
            "obj" => (craft_mesh::obj::read(&bytes, &limits, beside).map_err(cant)?, None),
            "stl" => (craft_mesh::stl::read(&bytes, &limits).map_err(cant)?, Some(Z_UP)),
            "ply" => (craft_mesh::ply::read(&bytes, &limits).map_err(cant)?, Some(Z_UP)),
            "3mf" => (craft_mesh::threemf::read(&bytes, &limits).map_err(cant)?, Some(Z_UP)),
            "fbx" => {
                let file = craft_mesh::fbx::read_document(&bytes, &limits).map_err(cant)?;
                let stand = file.axes_to_y_up();
                (file.scene(&limits, beside).map_err(cant)?, Some(stand).filter(|m| *m != craft_mesh::IDENTITY))
            }
            _ => return Err(format!("{name}: not a 3D model WordCraft can insert (GLB, glTF, OBJ, STL, PLY, FBX, 3MF)")),
        }
    };
    if scene.meshes.iter().any(|m| m.parts.iter().any(|p| p.material.is_none())) {
        // glTF's own default is a mirror of bare metal, which a file without colours didn't ask for.
        let plain = scene.materials.len();
        scene.materials.push(craft_mesh::Material::plain("", [0.6, 0.6, 0.6, 1.0]));
        for part in scene.meshes.iter_mut().flat_map(|m| &mut m.parts) {
            part.material.get_or_insert(plain);
        }
    }
    if let Some(transform) = stand {
        let children = std::mem::take(&mut scene.roots);
        scene.roots.push(scene.nodes.len());
        scene.nodes.push(craft_mesh::Node { transform, children, ..Default::default() });
    }
    craft_mesh::gltf::write_glb(&scene, &limits).map_err(cant)
}

/// The colour texture of the vertex colours of a model that has them: 5 bits of each channel.
const PALETTE: (u32, u32) = (256, 128);

struct Builder<'a> {
    scene: &'a Scene,
    out: Loaded,
    /// Per image of the scene, and whether it holds colours: its texture.
    images: std::collections::HashMap<(usize, bool, [Wrap; 2]), i32>,
    palette: Option<i32>,
}

fn prepare(scene: &Scene) -> Result<Loaded, String> {
    let limits = limits();
    let empty = Loaded {
        points: Vec::new(),
        solid: Vec::new(),
        see_through: Vec::new(),
        materials: Vec::new(),
        textures: Vec::new(),
        texels: Vec::new(),
        lo: [f64::INFINITY; 3],
        hi: [f64::NEG_INFINITY; 3],
        outer: Vec::new(),
    };
    let mut b = Builder { scene, out: empty, images: Default::default(), palette: None };
    let materials: Vec<u32> = scene.materials.iter().map(|m| b.material(m)).collect();
    let plain = b.material(&craft_mesh::Material::plain("", [0.6, 0.6, 0.6, 1.0]));
    let instances = scene.instances(&limits).map_err(|e| e.to_string())?;
    for (mesh, world) in instances {
        if let Some(mesh) = scene.meshes.get(mesh) {
            b.mesh(mesh, &world, &materials, plain)?;
        }
        if b.out.triangles() > limits.max_triangles || b.out.points.len() > limits.max_vertices {
            return Err("the 3D model has too many triangles".into());
        }
    }
    let mut out = b.out;
    if out.triangles() == 0 {
        return Err("the 3D model has no surface to show".into());
    }
    let used = out.solid.iter().chain(&out.see_through).flatten().filter_map(|i| out.points.get(*i as usize)).map(|p| p.at);
    let (mut lo, mut hi) = (out.lo, out.hi);
    for p in used.clone() {
        for ((lo, hi), v) in lo.iter_mut().zip(&mut hi).zip(p) {
            *lo = lo.min(v);
            *hi = hi.max(v);
        }
    }
    let outer = outermost(used);
    (out.lo, out.hi, out.outer) = (lo, hi, outer);
    Ok(out)
}

/// The farthest of `points` in each of many directions spread evenly over the sphere.
fn outermost(points: impl Iterator<Item = Vec3>) -> Vec<Vec3> {
    const DIRECTIONS: usize = 1024;
    let directions: Vec<Vec3> = (0..DIRECTIONS)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f64 + 0.5) / DIRECTIONS as f64;
            let (s, c) = (i as f64 * std::f64::consts::PI * (3.0 - 5f64.sqrt())).sin_cos();
            let r = (1.0 - y * y).sqrt();
            [r * c, y, r * s]
        })
        .collect();
    let mut all: Vec<Vec3> = points.collect();
    all.sort_by(|a, b| a.iter().zip(b).map(|(a, b)| a.total_cmp(b)).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal));
    all.dedup();
    if all.len() <= 4 * DIRECTIONS {
        return all;
    }
    let mut best: Vec<(f64, Vec3)> = vec![(f64::NEG_INFINITY, [0.0; 3]); DIRECTIONS];
    for p in all {
        for (d, b) in directions.iter().zip(&mut best) {
            let far = dot(*d, p);
            if far > b.0 {
                *b = (far, p);
            }
        }
    }
    best.into_iter().map(|(_, p)| p).collect()
}

impl Builder<'_> {
    fn material(&mut self, m: &craft_mesh::Material) -> u32 {
        let base = self.texture(m.base_color_texture, true);
        let mr = self.texture(m.metallic_roughness_texture, false);
        let (alpha_mode, alpha_cutoff) = match m.alpha_mode {
            AlphaMode::Opaque => (0, 0.5),
            AlphaMode::Mask(cutoff) => (1, cutoff),
            AlphaMode::Blend => (2, 0.5),
        };
        let share = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 };
        let glow = m.emissive.map(|v| if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 });
        let material = r3::Material {
            base: m.base_color.map(share),
            metallic: share(m.metallic),
            roughness: share(m.roughness),
            emissive: glow,
            normal_scale: if m.normal_scale.is_finite() { m.normal_scale.clamp(-10.0, 10.0) } else { 1.0 },
            occlusion_strength: share(m.occlusion_strength),
            alpha_mode,
            alpha_cutoff: share(alpha_cutoff),
            tex_base: base,
            tex_mr: mr,
            tex_normal: self.texture(m.normal_texture, false),
            tex_occlusion: self.texture(m.occlusion_texture, false),
            tex_emissive: self.texture(m.emissive_texture, true),
            // The inside of a thin or open model is shown rather than a hole.
            double_sided: true,
            unlit: m.unlit,
            ..Default::default()
        };
        self.out.materials.push(material);
        (self.out.materials.len() - 1) as u32
    }

    fn texture(&mut self, slot: Option<craft_mesh::TextureRef>, colors: bool) -> i32 {
        // Only the first set of coordinates is drawn with.
        let Some(slot) = slot.filter(|s| s.uv_set == 0) else { return -1 };
        let key = (slot.image, colors, slot.wrap);
        if let Some(t) = self.images.get(&key) {
            return *t;
        }
        let t = self.image(slot.image, colors, slot.wrap).unwrap_or(-1);
        self.images.insert(key, t);
        t
    }

    fn image(&mut self, index: usize, colors: bool, wrap: [Wrap; 2]) -> Option<i32> {
        let bytes = self.scene.images.get(index)?.data.as_ref()?;
        let mut img = match wordcraft_geom::picture::decode_memory(bytes) {
            Ok(img) => img,
            Err(e) => {
                log::warn!("a 3D model's texture can't be read: {e:?}");
                return None;
            }
        };
        if img.width().max(img.height()) > MAX_TEXTURE {
            img = img.resize(MAX_TEXTURE, MAX_TEXTURE, image::imageops::FilterType::Triangle);
        }
        let img = img.to_rgba8();
        if self.out.texels.len() + img.as_raw().len() / 4 > MAX_TEXELS {
            log::warn!("a 3D model's textures are too large; the rest are left out");
            return None;
        }
        let texels = img.pixels().map(|p| {
            let [r, g, b, a] = p.0.map(|v| f32::from(v) / 255.0);
            let c = [r, g, b].map(|v| if colors { r3::srgb_to_linear(v) } else { v });
            [c[0], c[1], c[2], a]
        });
        let side = |w: Wrap| match w {
            Wrap::Repeat => 0,
            Wrap::Clamp => 1,
            Wrap::Mirror => 2,
        };
        let offset = self.out.texels.len() as u32;
        self.out.texels.extend(texels);
        self.out.textures.push(r3::TexInfo { offset, width: img.width(), height: img.height(), wrap_u: side(wrap[0]), wrap_v: side(wrap[1]) });
        Some((self.out.textures.len() - 1) as i32)
    }

    /// The texture of all colours vertex colours are rounded to.
    fn palette(&mut self) -> i32 {
        if let Some(t) = self.palette {
            return t;
        }
        let offset = self.out.texels.len() as u32;
        let step = |v: u32| r3::srgb_to_linear((v & 31) as f32 / 31.0);
        self.out.texels.extend((0..PALETTE.0 * PALETTE.1).map(|i| [step(i >> 10), step(i >> 5), step(i), 1.0]));
        self.out.textures.push(r3::TexInfo { offset, width: PALETTE.0, height: PALETTE.1, wrap_u: 1, wrap_v: 1 });
        let t = (self.out.textures.len() - 1) as i32;
        self.palette = Some(t);
        t
    }

    fn mesh(&mut self, mesh: &craft_mesh::Mesh, world: &Mat4, materials: &[u32], plain: u32) -> Result<(), String> {
        let u = mesh.unified();
        let mirrored = craft_mesh::is_mirror(world);
        let ok = |i: usize| u.positions.get(i).map(|p| craft_mesh::transform_point(world, *p)).filter(|p| p.iter().all(|v| v.abs() < 1e30));
        for (part, triangles) in mesh.parts.iter().zip(&u.parts) {
            let source = part.material.and_then(|m| self.scene.materials.get(m));
            let mut material = part.material.and_then(|m| materials.get(m)).copied().unwrap_or(plain);
            let bend = source.and_then(|m| m.base_color_texture).and_then(|t| t.transform);
            // Colours of the vertices are drawn, a colour to a triangle, where no picture is.
            let painted = !u.colors.is_empty() && source.is_none_or(|m| m.base_color_texture.is_none());
            if painted {
                let t = self.palette();
                let mut m = self.out.materials.get(material as usize).copied().unwrap_or_default();
                m.tex_base = t;
                self.out.materials.push(m);
                material = (self.out.materials.len() - 1) as u32;
            }
            let has_tangents = part.has_tangents && !mesh.tangents.is_empty();
            if !has_tangents && let Some(m) = self.out.materials.get_mut(material as usize) {
                m.tex_normal = -1;
            }
            let clear = self.out.materials.get(material as usize).is_some_and(r3::Material::transparent);
            let flat = u.normals.is_empty() || painted;
            let mut seen: std::collections::HashMap<u32, u32> = Default::default();
            for t in triangles {
                let [a, b, c] = if mirrored { [t[0], t[2], t[1]] } else { *t };
                let (Some(pa), Some(pb), Some(pc)) = (ok(a as usize), ok(b as usize), ok(c as usize)) else { continue };
                let Some(face) = unit(super::cross(sub(pb, pa), sub(pc, pa))) else { continue };
                let color = painted.then(|| palette_at([a, b, c].map(|i| u.colors.get(i as usize).copied().unwrap_or([1.0; 4]))));
                let mut corner = |i: u32, at: Vec3| -> u32 {
                    if !flat && let Some(p) = seen.get(&i) {
                        return *p;
                    }
                    let i_ = i as usize;
                    let normal = u.normals.get(i_).and_then(|n| unit(craft_mesh::transform_normal(world, *n))).unwrap_or(face);
                    let uv = color.unwrap_or_else(|| {
                        let uv = u.uvs.get(i_).copied().unwrap_or_default();
                        let uv = bend.map_or(uv, |b| b.apply(uv));
                        uv.map(|v| if v.is_finite() { v.clamp(-1e6, 1e6) } else { 0.0 })
                    });
                    let tangent = u.corners.get(i_).filter(|_| has_tangents).and_then(|c| mesh.tangents.get(c.position as usize)).copied();
                    let tangent = tangent.map_or([1.0, 0.0, 0.0, 1.0], |[x, y, z, w]| {
                        let [x, y, z] = unit(sub(craft_mesh::transform_point(world, [x, y, z]), craft_mesh::transform_point(world, [0.0; 3])))
                            .unwrap_or([1.0, 0.0, 0.0]);
                        [x, y, z, if w < 0.0 { -1.0 } else { 1.0 }]
                    });
                    let n = self.out.points.len() as u32;
                    self.out.points.push(Point { at, normal, uv, tangent, material });
                    if !flat {
                        seen.insert(i, n);
                    }
                    n
                };
                let t = [corner(a, pa), corner(b, pb), corner(c, pc)];
                if clear { self.out.see_through.push(t) } else { self.out.solid.push(t) }
            }
        }
        Ok(())
    }
}

/// Where the palette has the mean of three colours.
fn palette_at(colors: [[f32; 4]; 3]) -> [f32; 2] {
    let level = |k: usize| {
        let mean = colors.iter().map(|c| c.get(k).copied().unwrap_or(1.0)).sum::<f32>() / 3.0;
        (r3::linear_to_srgb(if mean.is_finite() { mean.clamp(0.0, 1.0) } else { 1.0 }) * 31.0).round() as u32 & 31
    };
    let i = level(0) << 10 | level(1) << 5 | level(2);
    [((i % PALETTE.0) as f32 + 0.5) / PALETTE.0 as f32, ((i / PALETTE.0) as f32 + 0.5) / PALETTE.1 as f32]
}

/// Direct light and light from everywhere as this renderer takes them, for the strengths in Office's
/// markup (measured: storytold/deckcraft#743).
const DIRECT: f64 = 2.5 / std::f64::consts::PI;
const AMBIENT: f64 = 3.55;

/// The light on a surface to the light of the picture, as Office shows it: dark tones a little
/// darker, and bright ones never quite white (measured: storytold/deckcraft#743).
fn tone(v: f32) -> f32 {
    const TOE: f32 = 0.027;
    const KNEE: f32 = 0.35;
    if !v.is_finite() {
        return if v > 0.0 { 1.0 } else { 0.0 };
    }
    if v <= 2.0 * TOE {
        return v.max(0.0) * v.max(0.0) / (4.0 * TOE);
    }
    if v <= KNEE {
        return v - TOE;
    }
    let room = 1.0 - (KNEE - TOE);
    1.0 - room * (-(v - KNEE) / room).exp()
}

fn lit(scene: &mut r3::Scene, lights: &[Light]) {
    let small = |v: Vec3, k: f64| v.map(|c| (c * k).clamp(0.0, 1e6) as f32);
    let bare = r3::Light {
        kind: 0,
        pos: [0.0; 3],
        dir: [0.0, 0.0, -1.0],
        color: [0.0; 3],
        cos_inner: 1.0,
        cos_outer: 0.0,
        falloff: 0,
        radius: 1.0,
        falloff_distance: 0.0,
        shadow: -1,
        shadow_darkness: 0.0,
        shadow_diffusion: 0.0,
    };
    for light in lights {
        match *light {
            Light::Ambient(c) => {
                for (a, c) in scene.ambient.iter_mut().zip(small(c, AMBIENT)) {
                    *a += c;
                }
            }
            Light::Point { at, color } => {
                scene.lights.push(r3::Light { kind: 2, pos: at.map(|v| v as f32), color: small(color, DIRECT), falloff: 2, ..bare })
            }
            Light::Parallel { along, color } => scene.lights.push(r3::Light { dir: along.map(|v| v as f32), color: small(color, DIRECT), ..bare }),
            Light::Spot { at, along, half_angle, color } => scene.lights.push(r3::Light {
                kind: 1,
                pos: at.map(|v| v as f32),
                dir: along.map(|v| v as f32),
                color: small(color, DIRECT),
                falloff: 2,
                cos_inner: (half_angle * 0.8).to_radians().cos() as f32,
                cos_outer: half_angle.to_radians().cos() as f32,
                ..bare
            }),
        }
    }
}

/// The picture of a model for a document.
pub(super) fn draw(pose: &Pose, model: &Loaded, w: f64, h: f64) -> Result<Vec<u8>, String> {
    let side = (w.max(h) * PIXELS_PER_POINT).clamp(LEAST_SIDE, MOST_SIDE);
    let image = render(pose, model, (w, h), side, 2)?;
    wordcraft_geom::picture::encode_png(&image::DynamicImage::ImageRgba8(image))
}

/// The model in a frame `w` × `h` points, `side` pixels along its longer side, each of `smooth` ×
/// `smooth` samples.
pub(super) fn render(pose: &Pose, model: &Loaded, (w, h): (f64, f64), side: f64, smooth: u32) -> Result<image::RgbaImage, String> {
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return Err("the 3D model has no size".into());
    }
    let k = finite_side(side) / w.max(h);
    let pixels = |v: f64| (v * k).round().max(1.0) as u32;
    let (wide, tall) = (pixels(w), pixels(h));
    let turned = rotation(pose.rot);
    // Normals turn with the model, and lean the other way where it is stretched.
    let lean: Mat3 = [0, 1, 2].map(|r: usize| {
        [0, 1, 2].map(|c: usize| {
            let by = pose.scale.get(c).copied().unwrap_or(1.0);
            turned.get(r).and_then(|row| row.get(c)).copied().unwrap_or(0.0) / if by.abs() < 1e-9 { 1e-9 } else { by }
        })
    });
    let vertices: Vec<r3::Vertex> = model
        .points
        .iter()
        .map(|p| {
            let [x, y, z, side] = p.tangent;
            let tangent = unit(apply(&turned, [x, y, z])).unwrap_or([1.0, 0.0, 0.0]);
            r3::Vertex {
                pos: pose.place(&turned, p.at).map(|v| v as f32),
                normal: unit(apply(&lean, p.normal)).unwrap_or([0.0, 0.0, 1.0]).map(|v| v as f32),
                uv: p.uv,
                tangent: [tangent[0] as f32, tangent[1] as f32, tangent[2] as f32, side as f32],
                material: p.material,
            }
        })
        .collect();
    let mut order: Vec<(f64, [u32; 3])> = Vec::new();
    if !model.see_through.is_empty() {
        let forward = unit(sub(pose.target, pose.eye)).unwrap_or([0.0, 0.0, -1.0]);
        let away = |i: u32| vertices.get(i as usize).map_or(0.0, |v| dot(v.pos.map(f64::from), forward));
        order = model.see_through.iter().map(|t| (t.iter().map(|i| away(*i)).sum(), *t)).collect();
        // The farthest first: each is drawn over those behind it.
        order.sort_by(|a, b| b.0.total_cmp(&a.0));
    }
    let mut scene = r3::Scene {
        width: wide * smooth,
        height: tall * smooth,
        ssaa: smooth,
        vertices,
        opaque_count: (model.solid.len() * 3) as u32,
        indices: model.solid.iter().chain(order.iter().map(|(_, t)| t)).flatten().copied().collect(),
        materials: model.materials.clone(),
        textures: model.textures.clone(),
        texels: model.texels.clone(),
        linear_io: true,
        ..Default::default()
    };
    lit(&mut scene, &pose.lights);
    // The part of the view the frame shows.
    let shown = h / pose.view_pt.unwrap_or(h);
    let projection = match pose.view {
        View::Perspective(fov) => r3::Projection::Perspective { fov_y: (2.0 * ((fov / 2.0).to_radians().tan() * shown).atan()).to_degrees() },
        View::Parallel(height) => r3::Projection::Orthographic { height: height * shown },
    };
    let cant = |e: r3::RenderError| format!("the 3D model can't be drawn: {e}");
    r3::Camera { eye: pose.eye, target: pose.target, up: pose.up, projection }.apply(&mut scene).map_err(cant)?;
    let (picture, _) = r3::try_render_cpu(&scene, &r3::Limits::default()).map_err(cant)?;
    let mut out = Vec::with_capacity(picture.data.len() * 4);
    for [r, g, b, a] in picture.data {
        let a = if a.is_finite() { a.clamp(0.0, 1.0) } else { 0.0 };
        // Out of premultiplied light, into the straight colours of a PNG.
        let byte = |v: f32| if a > 0.0 { (r3::linear_to_srgb(tone(v / a)) * 255.0).round().clamp(0.0, 255.0) as u8 } else { 0 };
        out.extend([byte(r), byte(g), byte(b), (a * 255.0).round() as u8]);
    }
    image::RgbaImage::from_raw(picture.width, picture.height, out).ok_or_else(|| "the 3D model can't be drawn".into())
}

fn finite_side(side: f64) -> f64 {
    if side.is_finite() { side.clamp(1.0, MOST_SIDE) } else { 1.0 }
}
