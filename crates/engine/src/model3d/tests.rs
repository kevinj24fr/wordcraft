//! Models drawn from a box whose sides have colours of their own.

use super::*;

/// A box 2 wide, 1 tall and 1 deep, its middle off the origin: red in front (+Z), blue on the right
/// (+X), green on top (+Y), and the rest grey.
pub(crate) const BOX: &str = "mtllib box.mtl
v 4 0 0\nv 6 0 0\nv 6 1 0\nv 4 1 0\nv 4 0 1\nv 6 0 1\nv 6 1 1\nv 4 1 1
usemtl red\nf 5 6 7 8\nusemtl blue\nf 6 2 3 7\nusemtl green\nf 8 7 3 4\nusemtl grey\nf 2 1 4 3\nf 1 5 8 4\nf 1 2 6 5\n";
pub(crate) const COLORS: &str =
    "newmtl red\nKd 0.8 0.05 0.05\nnewmtl blue\nKd 0.05 0.05 0.8\nnewmtl green\nKd 0.05 0.6 0.05\nnewmtl grey\nKd 0.4 0.4 0.4\n";

fn boxed() -> (Arc<Loaded>, Pose) {
    let glb = to_glb("box.obj", BOX.into(), &mut |name| (name == "box.mtl").then(|| COLORS.into())).unwrap();
    let model = load(&Arc::new(glb)).unwrap();
    let mut pose = Pose::fitted(model.lo, model.hi);
    pose.size_to(&model, 200.0).unwrap();
    (model, pose)
}

/// The strongest channel in the middle of the picture: 0 red, 1 green, 2 blue.
fn middle(pose: &Pose, model: &Loaded) -> usize {
    let (w, h) = pose.frame(model, 100.0).unwrap();
    let img = pose.sketch(model, w, h, 100.0).unwrap();
    let p = img.get_pixel(img.width() / 2, img.height() / 2).0;
    assert_eq!(p[3], 255, "the model is there: {p:?}");
    (0..3).max_by_key(|k| p[*k]).unwrap()
}

#[test]
fn each_turn_shows_the_side_it_should() {
    let (model, mut pose) = boxed();
    for (rot, side) in [([0.0; 3], 0), ([0.0, 270.0, 0.0], 2), ([90.0, 0.0, 0.0], 1)] {
        pose.rot = rot;
        assert_eq!(middle(&pose, &model), side, "{rot:?}");
    }
    // Pulled to the left the right side comes to the front, and pulled down from there the top does.
    pose.rot = [0.0; 3];
    pose.turn_by(-90.0, 0.0);
    assert_eq!(middle(&pose, &model), 2);
    pose.turn_by(0.0, 90.0);
    assert_eq!(middle(&pose, &model), 1);
}

/// The frame is as wide and as tall as the model looks, and turning it back gives the frame back.
#[test]
fn the_frame_follows_the_outline() {
    let (model, mut pose) = boxed();
    let front = pose.frame(&model, 100.0).unwrap();
    assert!((front.0 - 200.0).abs() < 0.01 && (front.0 / front.1 - 2.0).abs() < 0.01, "{front:?}");
    let img = pose.sketch(&model, front.0, front.1, 400.0).unwrap();
    let reaches = |x: u32, y: u32| img.get_pixel(x, y).0[3] > 0;
    assert!(reaches(img.width() / 2, 1) && reaches(1, img.height() / 2), "the model fills its frame");
    pose.rot = [0.0, 270.0, 0.0];
    let side = pose.frame(&model, 50.0).unwrap();
    assert!(side.0 < front.0 * 0.7 && (side.0 / side.1 - 1.0).abs() < 0.01, "{side:?}");
    pose.rot = [0.0; 3];
    let back = pose.frame(&model, side.1).unwrap();
    assert!((back.0 - front.0).abs() < 1e-6 && (back.1 - front.1).abs() < 1e-6);
}

#[test]
fn a_pose_survives_its_markup() {
    let (model, mut wanted) = boxed();
    wanted.rot = [30.0, 350.5, 10.0];
    let (w, h) = wanted.frame(&model, 100.0).unwrap();
    let markup = wanted.embed("word/media/model3d1.glb".into(), w, h);
    assert!(markup.is_model_3d());
    assert_eq!(file(&markup), Some("word/media/model3d1.glb"));
    let close = |a: &Pose, b: &Pose| {
        let (a, b) = (a.frame(&model, h).unwrap(), b.frame(&model, h).unwrap());
        (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
    };
    let read = pose(&markup, h).unwrap();
    assert!(close(&read, &wanted) && read.lights.len() == wanted.lights.len());
    // Twice as large on the page, twice as large in the frame.
    let large = pose(&markup, 2.0 * h).unwrap().frame(&model, 2.0 * h).unwrap();
    assert!((large.0 - 2.0 * w).abs() < 0.02, "{large:?}");
    wanted.rot = [0.0, 90.0, 0.0];
    let again = pose(&with_pose(&markup, &wanted, w, h).unwrap(), h).unwrap();
    assert!(close(&again, &wanted) && again.rot == wanted.rot);
}

/// What is not known of a file's markup stays in it, but not the picture of the old turn.
#[test]
fn turning_keeps_the_rest_of_a_files_markup() {
    let (model, mut wanted) = boxed();
    let (w, h) = wanted.frame(&model, 100.0).unwrap();
    let mut m = wanted.embed("m.glb".into(), w, h);
    let extra = r#"<am3d:raster rName="R" rVer="1"/><am3d:extLst><a:ext uri="{1}"/></am3d:extLst>"#;
    m.xml = m.xml.replace("</am3d:trans>", &format!("</am3d:trans>{extra}"));
    wanted.rot = [0.0, 45.0, 0.0];
    let turned = with_pose(&m, &wanted, w, h).unwrap().xml;
    assert!(turned.contains(r#"ay="2700000""#) && turned.contains(r#"uri="{1}""#) && !turned.contains("raster"), "{turned}");
}

/// A printed part stands on the page as it does on the printer's bed.
#[test]
fn a_file_with_z_up_stands_upright() {
    let mut stl = String::from("solid pole\n");
    let side = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| {
        let v = |p: [f32; 3]| format!("vertex {} {} {}\n", p[0], p[1], p[2]);
        format!("facet normal 0 0 0\nouter loop\n{}{}{}endloop\nendfacet\n", v(a), v(b), v(c))
    };
    stl += &side([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 0.0, 10.0]);
    stl += &side([0.0, 0.0, 0.0], [0.5, 1.0, 0.0], [0.5, 0.0, 10.0]);
    stl += "endsolid pole\n";
    let model = load(&Arc::new(to_glb("pole.stl", stl.into(), &mut |_| None).unwrap())).unwrap();
    assert!((model.hi[1] - model.lo[1] - 10.0).abs() < 1e-3, "{:?} {:?}", model.lo, model.hi);
    let (w, h) = Pose::fitted(model.lo, model.hi).frame(&model, 100.0).unwrap();
    assert!(h > 5.0 * w);
}

/// Colours given to the points of a model, as scanners do, are drawn.
#[test]
fn vertex_colours_are_drawn() {
    let ply = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0 20 200 20\n2 0 0 20 200 20\n1 0 2 20 200 20\n3 0 1 2\n";
    let model = load(&Arc::new(to_glb("scan.ply", ply.into(), &mut |_| None).unwrap())).unwrap();
    assert_eq!(middle(&Pose::fitted(model.lo, model.hi), &model), 1);
}

/// Files and markup nobody made with care give an error or a picture, never a panic.
#[test]
fn hostile_input_is_refused_or_drawn() {
    let glb = to_glb("box.obj", BOX.into(), &mut |_| None).unwrap();
    for cut in (0..glb.len()).step_by(7) {
        let _ = load(&Arc::new(glb.get(..cut).unwrap().to_vec()));
        let mut bad = glb.clone();
        bad[cut] ^= 0x5a;
        if let Ok(model) = load(&Arc::new(bad)) {
            let pose = Pose::fitted(model.lo, model.hi);
            if let Some((w, h)) = pose.frame(&model, 100.0) {
                let _ = pose.sketch(&model, w, h, 32.0);
            }
        }
    }
    for name in ["x.glb", "x.gltf", "x.obj", "x.stl", "x.ply", "x.fbx", "x.3mf", "x.exe", "x"] {
        assert!(to_glb(name, b"nothing of the kind".to_vec(), &mut |_| None).and_then(|b| load(&Arc::new(b))).is_err(), "{name}");
    }
    let (model, pose0) = boxed();
    let good = pose0.embed("m.glb".into(), 100.0, 50.0).xml;
    for (from, to) in [
        ("fov=\"2700000\"", "fov=\"1e999\""),
        ("fov=\"2700000\"", "fov=\"-5\""),
        ("d=\"1000000\"", "d=\"0\""),
        ("viewportSz=\"", "viewportSz=\"99999999999999"),
        ("z=\"", "z=\"9999999999999"),
        ("dy=\"36000000\"", "dy=\"0\""),
        ("<am3d:camera>", "<am3d:camera/><am3d:other>"),
    ] {
        let m = Embedded { xml: good.replace(from, to), refs: Vec::new() };
        let Some(p) = pose(&m, 50.0) else { continue };
        let _ = p.frame(&model, 50.0);
        let _ = p.sketch(&model, 100.0, 50.0, 32.0);
    }
}
