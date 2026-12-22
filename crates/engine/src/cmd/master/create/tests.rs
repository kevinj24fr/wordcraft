//! Documents split into subdocuments: what goes into the new files, and what stays.

use super::super::tests::{Folder, book, targets, text};
use wordcraft_doc::numbering::Level;
use wordcraft_doc::{Path as DocPath, StoryRef};

use super::*;

fn style(s: &mut Session, block: usize, id: &str) {
    s.doc.para_mut(StoryRef::Body, &DocPath::top(block)).unwrap().props.style = Some(id.into());
}

/// A book saved in `f`: a first line, then two Heading 1 chapters, the first with a Heading 2.
fn long(f: &Folder) -> Session {
    let mut s = book(f, "My Book\nOne\nText one\nDetail\nMore\nTwo\nText two");
    for (block, id) in [(1, "Heading1"), (3, "Heading2"), (5, "Heading1")] {
        crate::cmd::para::ensure_builtin_style(&mut s, id);
        style(&mut s, block, id);
    }
    s
}

fn at(s: &mut Session, a: (usize, usize), b: (usize, usize)) {
    s.sel = Selection { anchor: Pos::body(a.0, a.1), focus: Pos::body(b.0, b.1) };
}

fn files(f: &Folder) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(&f.0)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    all.sort();
    all
}

/// Every chapter gets a file, and shown again they make the book there was, styles and all.
#[test]
fn a_long_document_becomes_a_book_that_reads_the_same() {
    let f = Folder::new("create");
    let mut s = long(&f);
    let before = s.doc.body.clone();
    let lines = |s: &Session| -> Vec<(String, Option<String>)> {
        s.doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .map(|p| (p.plain_text().replace(wordcraft_doc::para::OBJ, ""), p.props.style.clone().filter(|x| x != "Normal")))
            .collect()
    };
    let was = lines(&s);
    s.run("master.create", &json!({"level": 1})).unwrap();
    assert_eq!(files(&f), ["One.docx", "Two.docx"]);
    assert_eq!((targets(&s), text(&s).len()), (vec!["One.docx".to_string(), "Two.docx".into()], 3));
    s.run("master.show", &json!({})).unwrap();
    assert_eq!(lines(&s), was);
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.body, before);
}

/// The first selected heading gives the level: the ones below it stay in its chapter. With only a
/// caret it is the heading above.
#[test]
fn the_selection_says_which_headings_are_split_off() {
    for (a, b, want) in [((1, 0), (6, 2), vec!["One.docx", "Two.docx"]), ((3, 0), (4, 1), vec!["Detail.docx"]), ((6, 1), (6, 1), vec!["Two.docx"])] {
        let f = Folder::new("select");
        let mut s = long(&f);
        at(&mut s, a, b);
        s.run("master.create", &json!({})).unwrap();
        assert_eq!(files(&f), want);
    }
    let f = Folder::new("above");
    let mut s = long(&f);
    at(&mut s, (0, 0), (0, 0));
    assert!(s.run("master.create", &json!({})).is_err(), "there is no heading above the first line");
    assert!(files(&f).is_empty());
}

/// A file that is there is never written over, and a heading that is no file name still gets one.
#[test]
fn names_are_new_and_safe() {
    let f = Folder::new("names");
    let there = f.0.join("One.docx");
    std::fs::write(&there, "mine").unwrap();
    let mut s = long(&f);
    s.run("master.create", &json!({"level": 1})).unwrap();
    assert_eq!(std::fs::read(&there).unwrap(), b"mine");
    assert_eq!(targets(&s), ["One%202.docx", "Two.docx"]);
    for heading in ["../../etc/passwd", "a:b|c?", "...", "NUL", "", "C:\\x"] {
        let stem = file_stem(heading);
        assert!(!stem.is_empty() && !stem.contains(['/', '\\', ':', '|', '?']) && !stem.starts_with('.'), "{heading:?}: {stem:?}");
        assert!(!crate::file_access::is_device_name(&stem), "{stem}");
    }
    assert!(file_stem(&"é".repeat(5000)).chars().count() <= MAX_NAME);
}

/// A chapter's file holds nothing of the others, whose notes and comments stay out of it; and the
/// book keeps nothing of the chapter's.
#[test]
fn each_file_has_only_its_own_notes_and_comments() {
    let f = Folder::new("parts");
    let mut s = long(&f);
    for (block, note) in [(2, "note one"), (6, "note two")] {
        at(&mut s, (block, 4), (block, 4));
        s.run("references.footnote", &json!({"text": note})).unwrap();
        at(&mut s, (block, 0), (block, 4));
        s.run("review.newComment", &json!({"text": format!("comment on {note}")})).unwrap();
    }
    let all = |d: &Document| serde_json::to_string(d).unwrap();
    assert!(all(&s.doc).contains("note one") && all(&s.doc).contains("comment on note two"));
    s.run("master.create", &json!({"level": 1})).unwrap();
    let one = all(&crate::io::open_path(&f.0.join("One.docx")).unwrap());
    let two = all(&crate::io::open_path(&f.0.join("Two.docx")).unwrap());
    assert!(one.contains("comment on note one") && !one.contains("note two") && !one.contains("Text two"), "{one}");
    assert!(two.contains("comment on note two") && !two.contains("note one") && !two.contains("Text one"), "{two}");
    assert!(!all(&s.doc).contains("note one") && !all(&s.doc).contains("note two"));
}

/// A chapter that ends a section leaves the break in the book, and takes the page and the running
/// header, inherited or not, into its file.
#[test]
fn sections_and_their_headers_are_kept() {
    let f = Folder::new("sections");
    let mut s = long(&f);
    let header = s.doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Running header", Default::default())))]);
    let headers = HeaderSet { default: Some(header), ..Default::default() };
    s.doc.para_mut(StoryRef::Body, &DocPath::top(0)).unwrap().section = Some(Box::new(SectionProps { headers, ..Default::default() }));
    let wide = SectionProps { landscape: true, page_w: 792.0, page_h: 612.0, ..Default::default() };
    s.doc.para_mut(StoryRef::Body, &DocPath::top(4)).unwrap().section = Some(Box::new(wide));
    s.run("master.create", &json!({"level": 1})).unwrap();
    let sections: Vec<bool> = s.doc.sections().iter().map(|(_, p)| p.landscape).collect();
    assert_eq!(sections, [false, true, false], "the book's sections");
    for (name, landscape) in [("One.docx", true), ("Two.docx", false)] {
        let d = crate::io::open_path(&f.0.join(name)).unwrap();
        assert_eq!((d.sections().len(), d.last_section.landscape), (1, landscape), "{name}");
        let header = d.last_section.headers.default.unwrap();
        assert_eq!(d.plain_text(StoryRef::Part(header)).trim(), "Running header", "{name}");
    }
    s.run("master.show", &json!({})).unwrap();
    let first = shown(&s.doc)[0].first;
    let sections = s.doc.sections();
    assert!(sections[s.doc.section_index_of(first)].1.landscape, "shown, the chapter is on its own pages again");
}

/// What starts in a chapter and ends after it would be torn in two: nothing is split, and no file
/// is left behind.
#[test]
fn a_chapter_is_not_split_off_through_something() {
    let f = Folder::new("torn");
    let mut s = long(&f);
    at(&mut s, (4, 0), (5, 2));
    s.run("insert.bookmark", &json!({"name": "across"})).unwrap();
    let before = s.doc.body.clone();
    let e = s.run("master.create", &json!({"level": 1})).unwrap_err().to_string();
    assert!(e.contains("bookmark"), "{e}");
    assert_eq!((files(&f).len(), s.doc.body == before), (0, true));
}

/// A reference from one chapter to another is reported, and finds its place in the book shown.
#[test]
fn references_between_chapters_are_reported_and_work_in_the_book() {
    let f = Folder::new("refs");
    let mut s = long(&f);
    at(&mut s, (6, 0), (6, 8));
    s.run("insert.bookmark", &json!({"name": "goal"})).unwrap();
    for block in [2, 6] {
        at(&mut s, (block, 0), (block, 0));
        s.run("insert.field", &json!({"instr": "REF goal"})).unwrap();
    }
    let r = s.run("master.create", &json!({"level": 1})).unwrap();
    assert_eq!(r["crossReferences"], json!(1), "only the one from the other chapter: {r}");
    s.run("master.show", &json!({})).unwrap();
    s.run("references.updateFields", &json!({"all": true})).unwrap();
    assert!(text(&s)[2].contains("Text two"), "{:?}", text(&s));
}

/// Headings numbered by a list of their own, not their style's, are numbered on from chapter to
/// chapter in the book, shown or unlinked, as they were before.
#[test]
fn heading_numbers_go_on_through_the_chapters() {
    let f = Folder::new("numbers");
    let mut s = long(&f);
    let level = Level { style: Some("Heading1".into()), ..Default::default() };
    let numbering = Arc::make_mut(&mut s.doc.numbering);
    numbering.abstracts.push(wordcraft_doc::numbering::AbstractNum { id: 70, levels: vec![level], ..Default::default() });
    numbering.nums.push(wordcraft_doc::numbering::Num { id: 70, abstract_id: 70, ..Default::default() });
    for block in [1, 5] {
        let num = wordcraft_doc::props::NumRef { num: 70, level: 0 };
        s.doc.para_mut(StoryRef::Body, &DocPath::top(block)).unwrap().props.numbering = Some(num);
    }
    s.run("master.create", &json!({"level": 1})).unwrap();
    for (id, params) in [("master.show", json!({})), ("master.unlink", json!({"all": true}))] {
        s.run(id, &params).unwrap();
        let lists: Vec<u32> = s.doc.body.iter().filter_map(|b| b.as_para()?.props.numbering).map(|n| n.num).collect();
        assert_eq!(lists, [70, 70], "{id}: one list");
        s.run("edit.undo", &json!({})).unwrap();
    }
}

/// Where splitting would lose the links or the password, or write beside no file, it isn't offered.
#[test]
fn it_is_refused_where_chapters_could_not_be_kept() {
    let f = Folder::new("refused");
    let mut s = long(&f);
    let refused = |s: &mut Session, why: &str| {
        assert!(s.run("master.create", &json!({"level": 1})).is_err(), "{why}");
        assert!(files(&f).is_empty(), "{why}");
    };
    s.path = None;
    refused(&mut s, "not saved");
    s.path = Some(f.0.join("Book.odt"));
    refused(&mut s, "a format without links");
    s.path = Some(f.0.join("Book.docx"));
    s.doc.settings.protection = Some("trackedChanges".into());
    refused(&mut s, "protected");
    s.doc.settings.protection = None;
    s.path = Some(f.0.join("Nowhere/Book.docx"));
    refused(&mut s, "a folder that is gone");
}

/// Merged chapters read in the book as they did apart, notes and sections too, in one new file;
/// the files they came from are not touched.
#[test]
fn merged_subdocuments_read_the_same_and_keep_their_old_files() {
    let f = Folder::new("merge");
    let mut s = long(&f);
    at(&mut s, (6, 4), (6, 4));
    s.run("references.footnote", &json!({"text": "note two"})).unwrap();
    let wide = SectionProps { landscape: true, page_w: 792.0, page_h: 612.0, ..Default::default() };
    s.doc.para_mut(StoryRef::Body, &DocPath::top(4)).unwrap().section = Some(Box::new(wide));
    s.run("master.create", &json!({"level": 1})).unwrap();
    let read = |s: &mut Session| {
        s.run("master.show", &json!({})).unwrap();
        let lines: Vec<String> = text(s).iter().map(|t| t.replace(wordcraft_doc::para::OBJ, "")).filter(|t| !t.is_empty()).collect();
        let two = s.doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.plain_text().contains("Text two"))).unwrap();
        let wide: Vec<bool> = s.doc.sections().iter().map(|(_, p)| p.landscape).collect();
        let out = (lines, wide, s.doc.section_index_of(two));
        s.run("edit.undo", &json!({})).unwrap();
        out
    };
    let (apart, old) = (read(&mut s), ["One.docx", "Two.docx"].map(|n| std::fs::read(f.0.join(n)).unwrap()));
    at(&mut s, (1, 0), (1, 0));
    assert!(s.run("master.merge", &json!({})).is_err(), "one is not enough");
    at(&mut s, (1, 0), (2, 0));
    s.run("master.merge", &json!({})).unwrap();
    assert_eq!(targets(&s), ["One%202.docx"]);
    assert_eq!(read(&mut s), apart);
    assert_eq!(["One.docx", "Two.docx"].map(|n| std::fs::read(f.0.join(n)).unwrap()), old);
    assert!(s.doc.parts.values().all(|p| p.kind != PartKind::Footnote), "the note went with its chapter");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(targets(&s), ["One.docx", "Two.docx"]);
}
