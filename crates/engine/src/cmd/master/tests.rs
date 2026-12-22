//! Subdocuments linked, listed and unlinked with real files in a folder of their own.

use super::*;

/// A folder for one test, removed when it is dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("wordcraft-master-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Part 1")).unwrap();
        Folder(dir)
    }

    /// Save `lines` as the document `name`, its first line a Heading 1.
    fn chapter(&self, name: &str, lines: &str) -> String {
        let mut d = Document::from_text(lines);
        d.para_mut(StoryRef::Body, &DocPath::top(0)).unwrap().props.style = Some("Heading1".into());
        self.save(name, &d)
    }

    fn save(&self, name: &str, d: &Document) -> String {
        let path = self.0.join(name);
        crate::io::save_path(&path, d).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A session on a book saved in `f`, with the text `text`.
fn book(f: &Folder, text: &str) -> Session {
    let mut s = Session::new(Document::from_text(text));
    s.path = Some(f.0.join("Book.docx"));
    s.sel = Selection::caret(s.doc.clamp(&Pos::body(usize::MAX, usize::MAX)));
    s
}

fn text(s: &Session) -> Vec<String> {
    s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect()
}

fn targets(s: &Session) -> Vec<String> {
    links(&s.doc).into_iter().map(|(_, t)| t).collect()
}

#[test]
fn chapters_are_linked_in_order_and_relative_to_the_book() {
    let f = Folder::new("link");
    let (one, two) = (f.chapter("Chapter 1.docx", "One\nText one"), f.chapter("Part 1/Two é.docx", "Two\nText two"));
    let mut s = book(&f, "My Book");
    s.run("master.insert", &json!({"path": one})).unwrap();
    s.run("master.insert", &json!({"path": two})).unwrap();
    assert_eq!(targets(&s), ["Chapter%201.docx", "Part%201/Two%20%C3%A9.docx"], "the book can move with its folder");
    assert_eq!(text(&s), ["My Book", "Chapter 1.docx", "Two é.docx", ""], "each link shows its file");
    let list = s.run("master.subdocuments", &json!({})).unwrap();
    let found: Vec<bool> = list["subdocuments"].as_array().unwrap().iter().map(|x| x["found"].as_bool().unwrap()).collect();
    assert_eq!(found, [true, true], "{list}");
    std::fs::remove_file(&two).unwrap();
    assert_eq!(s.run("master.subdocuments", &json!({})).unwrap()["subdocuments"][1]["found"], json!(false));
}

#[test]
fn unlinking_brings_the_chapters_in_with_their_formatting() {
    let f = Folder::new("unlink");
    let mut s = book(&f, "My Book");
    for (name, lines) in [("1.docx", "One\nText one"), ("2.docx", "Two\nText two")] {
        let path = f.chapter(name, lines);
        s.run("master.insert", &json!({"path": path})).unwrap();
    }
    let linked = s.doc.clone();
    assert_eq!(s.run("master.unlink", &json!({"all": true})).unwrap()["unlinked"], json!(2));
    assert_eq!(text(&s), ["My Book", "One", "Text one", "Two", "Text two", ""]);
    let styles: Vec<_> = s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.props.style.clone().unwrap_or_default()).collect();
    assert_eq!((styles[1].as_str(), styles[3].as_str()), ("Heading1", "Heading1"), "{styles:?}");
    assert_ne!(styles[2], "Heading1", "{styles:?}");
    assert!(targets(&s).is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.body, linked.body, "one undo links them all again");
}

#[test]
fn one_subdocument_is_unlinked_at_the_caret() {
    let f = Folder::new("one");
    let mut s = book(&f, "My Book");
    for name in ["1.docx", "2.docx"] {
        let path = f.chapter(name, name);
        s.run("master.insert", &json!({"path": path})).unwrap();
    }
    assert!(s.run("master.unlink", &json!({})).is_err(), "the caret is on neither");
    s.sel = Selection::caret(Pos::body(links(&s.doc)[1].0, 0));
    s.run("master.unlink", &json!({})).unwrap();
    assert_eq!(targets(&s), ["1.docx"]);
}

/// A chapter's file that is gone stops the unlinking before anything changes.
#[test]
fn a_missing_chapter_leaves_the_document_as_it_was() {
    let f = Folder::new("missing");
    let mut s = book(&f, "My Book");
    let paths = ["1.docx", "2.docx"].map(|n| f.chapter(n, n));
    for path in &paths {
        s.run("master.insert", &json!({"path": path})).unwrap();
    }
    std::fs::remove_file(&paths[0]).unwrap();
    let before = s.doc.body.clone();
    assert!(s.run("master.unlink", &json!({"all": true})).is_err());
    assert_eq!(s.doc.body, before);
}

/// A chapter that links subdocuments of its own names them from its folder; brought into the
/// book, the links still find them.
#[test]
fn a_nested_masters_links_follow_it_into_the_book() {
    let f = Folder::new("nested");
    let section = f.chapter("Part 1/Section.docx", "Section");
    let mut part = Document::from_text("Part");
    let inner = InlineObject::subdocument("Section.docx".into(), "Section.docx".into());
    part.insert_object(&Pos::body(0, 4), inner, &Default::default()).unwrap();
    relink(&mut part, &f.0.join("Part 1/Part.docx"), Some(&f.0.join("Book.docx")));
    let mut s = Session::new(part);
    s.path = Some(f.0.join("Book.docx"));
    assert_eq!(targets(&s), ["Part%201/Section.docx"]);
    assert_eq!(resolve(&s, &targets(&s)[0]), Some(PathBuf::from(section)));
}

/// A link comes from the document, so it never sends a read to another machine, and a file that
/// is no document, or the book itself, isn't linked.
#[test]
fn unsafe_and_useless_links_are_refused() {
    let f = Folder::new("unsafe");
    for target in ["//evil.example/share/C.docx", "file://evil.example/C.docx", "%5C%5Cevil.example%5Cshare%5CC.docx", "https://example.com/C.docx"] {
        let mut s = book(&f, "");
        s.doc.insert_object(&Pos::body(0, 0), InlineObject::subdocument(target.into(), "C".into()), &Default::default()).unwrap();
        let err = s.run("master.unlink", &json!({"all": true})).unwrap_err().to_string();
        assert!(err.contains("not a local file"), "{target}: {err}");
    }
    let mut s = book(&f, "My Book");
    let own = f.save("Book.docx", &s.doc);
    std::fs::write(f.0.join("broken.docx"), b"not a document").unwrap();
    for path in [own, f.0.join("broken.docx").to_string_lossy().into_owned(), f.0.join("none.docx").to_string_lossy().into_owned()] {
        assert!(s.run("master.insert", &json!({"path": path})).is_err(), "{path}");
    }
    assert_eq!(text(&s), ["My Book"]);
}
