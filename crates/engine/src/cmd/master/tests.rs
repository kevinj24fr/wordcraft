//! Subdocuments linked, listed and unlinked with real files in a folder of their own.

use wordcraft_doc::para_block;

use super::*;

/// A folder for one test, removed when it is dropped.
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
    pub(super) fn new(tag: &str) -> Folder {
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
pub(super) fn book(f: &Folder, text: &str) -> Session {
    let mut s = Session::new(Document::from_text(text));
    s.path = Some(f.0.join("Book.docx"));
    s.sel = Selection::caret(s.doc.clamp(&Pos::body(usize::MAX, usize::MAX)));
    s
}

pub(super) fn text(s: &Session) -> Vec<String> {
    s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect()
}

pub(super) fn targets(s: &Session) -> Vec<String> {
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

/// A book of the text "My Book" and two chapters, One with a footnote and Two with a table last.
fn two_chapters(f: &Folder) -> Session {
    let mut one = Document::from_text("One\nText one");
    let body = vec![para_block(Paragraph::with_text("A note.", Default::default()))];
    let id = one.add_part(wordcraft_doc::PartKind::Footnote, body);
    let note = InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, custom: String::new() };
    one.insert_object(&Pos::body(1, 8), note, &Default::default()).unwrap();
    let mut two = Document::from_text("Two");
    two.body.insert(0, Arc::new(Block::Table(wordcraft_doc::Table::new(2, 2, 200.0))));
    let mut s = book(f, "My Book");
    for (name, d) in [("1.docx", &one), ("2.docx", &two)] {
        let path = f.save(name, d);
        s.run("master.insert", &json!({"path": path})).unwrap();
    }
    s
}

#[test]
fn chapters_shown_and_hidden_again_leave_the_book_as_it_was() {
    let f = Folder::new("show");
    let mut s = two_chapters(&f);
    let (body, parts) = (s.doc.body.clone(), s.doc.parts.len());
    assert_eq!(s.run("master.show", &json!({})).unwrap()["shown"], json!(2));
    let all = text(&s).join("|");
    assert!(all.contains("Text one") && all.contains("Two") && !all.contains("1.docx"), "{all}");
    assert_eq!(s.doc.parts.len(), parts + 1, "the chapter's footnote is there");
    let list = s.run("master.subdocuments", &json!({})).unwrap();
    assert!(list["subdocuments"].as_array().unwrap().iter().all(|x| x["shown"] == json!(true) && x["found"] == json!(true)), "{list}");
    s.run("master.hide", &json!({})).unwrap();
    assert_eq!(text(&s), ["My Book", "1.docx", "2.docx", ""]);
    assert_eq!(targets(&s), ["1.docx", "2.docx"]);
    assert_eq!((s.doc.body.len(), s.doc.parts.len()), (body.len(), parts), "nothing of the chapters stays");
}

/// Saving while the chapters are shown writes their links to a Word file, not their text, and
/// leaves them shown; a format without links gets the whole book.
#[test]
fn a_word_file_holds_links_and_other_formats_the_whole_book() {
    let f = Folder::new("save");
    let mut s = two_chapters(&f);
    s.run("master.show", &json!({})).unwrap();
    let whole = String::from_utf8(crate::io::save_bytes("Book.txt", &s.doc).unwrap()).unwrap();
    assert!(whole.contains("Text one"), "{whole}");
    s.run("file.save", &json!({})).unwrap();
    assert!(text(&s).join("|").contains("Text one"), "still shown");
    let saved = crate::io::open_path(&f.0.join("Book.docx")).unwrap();
    let all: Vec<String> = saved.body.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect();
    assert_eq!(all, ["My Book", "1.docx", "2.docx", ""]);
    assert!(saved.parts.values().all(|p| p.kind != wordcraft_doc::PartKind::Footnote), "no chapter's footnote is left in it");
}

/// Nothing changes a chapter here, by typing, formatting or deleting, whole or in part: the change
/// would be lost, as the chapter's file is not written. The rest of the book is edited as ever.
#[test]
fn a_shown_chapter_is_not_changed() {
    let f = Folder::new("guard");
    let mut s = two_chapters(&f);
    s.run("master.show", &json!({})).unwrap();
    let c = &shown(&s.doc)[0];
    let (first, last) = (c.first, c.last);
    let before = s.doc.body.clone();
    let inside = |s: &Session| Selection { anchor: s.doc.clamp(&Pos::body(first, 5)), focus: s.doc.clamp(&Pos::body(last, 4)) };
    let across = |s: &Session| Selection { anchor: Pos::body(0, 2), focus: s.doc.clamp(&Pos::body(last, 4)) };
    for (what, sel) in [("inside", inside(&s)), ("across", across(&s))] {
        for (id, params) in [
            ("text.insert", json!({"text": "x"})),
            ("format.bold", json!({})),
            ("text.backspace", json!({})),
            ("para.align", json!({"value": "center"})),
            ("edit.replaceAll", json!({"find": "Text", "replace": "x"})),
        ] {
            s.sel = sel.clone();
            assert!(s.run(id, &params).is_err(), "{id} {what}");
            assert_eq!(s.doc.body, before, "{id} {what}");
        }
    }
    s.sel = Selection::caret(Pos::body(0, 7));
    s.run("text.insert", &json!({"text": "!"})).unwrap();
    assert_eq!(text(&s)[0], "My Book!");
    s.run("master.hide", &json!({})).unwrap();
    assert_eq!(targets(&s).len(), 2);
}

/// A link in a paragraph that also ends a section: the paragraph and its section stay, below the
/// chapter while it is shown and with the link after.
#[test]
fn a_link_that_ends_a_section_keeps_it() {
    let f = Folder::new("section");
    let path = f.chapter("1.docx", "One\nText one");
    let mut s = book(&f, "My Book");
    s.run("master.insert", &json!({"path": path})).unwrap();
    let section = wordcraft_doc::SectionProps { landscape: true, ..Default::default() };
    s.doc.para_mut(StoryRef::Body, &DocPath::top(1)).unwrap().section = Some(Box::new(section));
    let before = s.doc.body.clone();
    s.run("master.show", &json!({})).unwrap();
    assert_eq!(s.doc.sections().iter().filter(|x| x.1.landscape).count(), 1);
    s.run("master.hide", &json!({})).unwrap();
    assert_eq!(s.doc.body, before);
}

/// A table of contents of the book lists the chapters shown in it.
#[test]
fn a_table_of_contents_covers_the_shown_chapters() {
    let f = Folder::new("toc");
    let mut s = book(&f, "My Book");
    for name in ["Alpha", "Beta"] {
        let path = f.chapter(&format!("{name}.docx"), &format!("{name}\nText"));
        s.run("master.insert", &json!({"path": path})).unwrap();
    }
    s.run("master.show", &json!({})).unwrap();
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("references.toc", &json!({})).unwrap();
    s.run("references.updateToc", &json!({})).unwrap();
    let toc: Vec<String> = text(&s).into_iter().take_while(|t| !t.contains("My Book")).collect();
    assert!(toc.iter().any(|t| t.contains("Alpha")) && toc.iter().any(|t| t.contains("Beta")), "{toc:?}");
}
