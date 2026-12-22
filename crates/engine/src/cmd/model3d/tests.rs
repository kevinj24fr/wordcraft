//! A 3D model in a document: inserted, turned, undone and saved.

use super::*;
use wordcraft_doc::{Document, StoryRef};

const BOX: &str =
    "v 0 0 0\nv 2 0 0\nv 2 1 0\nv 0 1 0\nv 0 0 1\nv 2 0 1\nv 2 1 1\nv 0 1 1\nf 5 6 7 8\nf 6 2 3 7\nf 8 7 3 4\nf 2 1 4 3\nf 1 5 8 4\nf 1 2 6 5\n";

fn session() -> Session {
    let mut s = Session::new(Document::from_text("A model: "));
    s.run("caret.docEnd", &json!({})).unwrap();
    s
}

fn insert(s: &mut Session, params: Value) -> Value {
    s.run("insert.model3d", &params).unwrap()
}

fn object(s: &Session) -> InlineObject {
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    p.objects.iter().find(|o| o.is_drawing()).cloned().unwrap()
}

fn data(text: &str) -> String {
    crate::cmd::insert::base64_encode(text.as_bytes())
}

#[test]
fn a_model_is_inserted_turned_and_undone() {
    let mut s = session();
    let r = insert(&mut s, json!({"data": data(BOX), "name": "box.obj", "alt": "A box"}));
    assert_eq!(r["triangles"], json!(12));
    let front = object(&s);
    let (_, _, (w, h)) = target(&s).expect("it is selected for the 3D Model tab");
    assert!((w - SIZE).abs() < 0.1 && h < w, "{w} × {h}");
    s.run("model3d.view", &json!({"view": "right"})).unwrap();
    let (_, _, side) = target(&s).unwrap();
    assert!((side.0 - side.1).abs() < 0.5, "from the side the box is square: {side:?}");
    assert_ne!(object(&s), front);
    assert_eq!(object(&s).alt_text(), "A box");
    s.run("model3d.rotate", &json!({"x": 10})).unwrap();
    let state = s.run("model3d.state", &json!({})).unwrap();
    assert_eq!((state["x"].as_f64(), state["y"].as_f64()), (Some(10.0), Some(270.0)), "Y stays: {state}");
    s.run("model3d.reset", &json!({"size": true})).unwrap();
    assert!((target(&s).unwrap().2.0 - w).abs() < 0.1);
    for _ in 0..3 {
        s.run("edit.undo", &json!({})).unwrap();
    }
    assert_eq!(object(&s), front, "a step for each turn");
}

/// A floating model turns around its middle.
#[test]
fn a_turned_model_stays_where_it_is() {
    let mut s = session();
    insert(&mut s, json!({"data": data(BOX), "name": "box.obj"}));
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    let middle = |s: &Session| {
        let InlineObject::Image { w, h, float, .. } = object(s) else { panic!("a picture") };
        (float.x + w / 2.0, float.y + h / 2.0)
    };
    let was = middle(&s);
    s.run("model3d.turn", &json!({"right": 60, "down": 20})).unwrap();
    let now = middle(&s);
    assert!((was.0 - now.0).abs() < 0.01 && (was.1 - now.1).abs() < 0.01, "{was:?} {now:?}");
}

/// Saved as a Word document and opened again it is still a model that turns, from where it was.
#[test]
fn a_model_turns_on_after_a_save() {
    let mut s = session();
    insert(&mut s, json!({"data": data(BOX), "name": "box.obj"}));
    s.run("model3d.rotate", &json!({"y": 90})).unwrap();
    let saved = crate::io::save_bytes("a.docx", &s.doc).unwrap();
    let mut t = Session::new(crate::io::open_bytes("a.docx", &saved).unwrap());
    t.run("caret.docEnd", &json!({})).unwrap();
    assert_eq!(t.run("model3d.state", &json!({})).unwrap()["y"], json!(90.0));
    let (_, _, side) = target(&t).unwrap();
    t.run("model3d.reset", &json!({})).unwrap();
    let (_, _, front) = target(&t).unwrap();
    assert!(front.0 > 1.5 * side.0, "{side:?} {front:?}");
}

/// A file with a model and no picture of it shows one when it is opened.
#[test]
fn a_model_without_a_picture_is_drawn_on_opening() {
    let mut s = session();
    insert(&mut s, json!({"data": data(BOX), "name": "box.obj"}));
    let pos = target(&s).unwrap().0;
    edit_obj(&mut s, &pos, |o| {
        if let InlineObject::Image { media, .. } = o {
            media.clear();
        }
    })
    .unwrap();
    let saved = crate::io::save_bytes("a.docx", &s.doc).unwrap();
    let doc = crate::io::open_bytes("a.docx", &saved).unwrap();
    let InlineObject::Image { media, .. } = object(&Session::new(doc.clone())) else { panic!("a picture") };
    assert!(doc.media.contains_key(&media));
}

/// A model's materials come from its own folder only, and what is missing is said.
#[test]
fn only_files_beside_the_model_are_read() {
    let dir = std::env::temp_dir().join(format!("wordcraft-model3d-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("in")).unwrap();
    for (at, text) in [("in/near.mtl", "newmtl a\nKd 1 0 0\n"), ("far.mtl", "newmtl b\nKd 0 1 0\n"), ("in/box.obj", "")] {
        std::fs::write(dir.join(at), text).unwrap();
    }
    std::fs::write(dir.join("in/box.obj"), format!("mtllib near.mtl\nmtllib ../far.mtl\n{BOX}")).unwrap();
    let mut s = session();
    let r = insert(&mut s, json!({"path": dir.join("in/box.obj")}));
    assert_eq!(r["missing"], json!(["far.mtl"]));
    assert!(s.status.contains("far.mtl"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A new picture in the model's place is a picture.
#[test]
fn a_changed_picture_is_no_model() {
    let mut s = session();
    insert(&mut s, json!({"data": data(BOX), "name": "box.obj"}));
    let InlineObject::Image { media, .. } = object(&s) else { panic!("a picture") };
    let png = crate::cmd::insert::base64_encode(&s.doc.media[&media].clone());
    s.run("picture.change", &json!({"data": png})).unwrap();
    assert!(target(&s).is_none() && s.run("model3d.turn", &json!({"right": 5})).is_err());
}
