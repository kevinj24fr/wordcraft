//! Master documents: a document that links its chapters, each kept in a file of its own. A link is
//! an object in a paragraph ([`InlineObject::subdocument`], DOCX's `w:subDoc`).
//!
//! A chapter can be shown in place ([`show`]): its content, inside a content control whose tag names
//! the file, takes the link's place until it is hidden again. It is there to read, print, number and
//! index as one book, and is never written: a command that would change it is refused
//! ([`check_after`]), and a save in a Word format writes the links ([`with_links`]). To change a
//! chapter, open its own file.
//!
//! A chapter's file is read only when a command here is run, never because a document was opened,
//! and only a local one: its path comes from the document (see [`local_path`]).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::control::{ControlEvent, control_events, pair_events};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::numbering::{Level, Numbering};
use wordcraft_doc::{Block, ContentControl, ControlKind, ControlLock, Document, InlineObject, Paragraph, Path as DocPath, Pos, StoryRef};

use super::sel_result;
use super::templates::{local_path, percent_decode};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("master.create", "Create Subdocument", "Outlining › Master Document", create::create)
            .params(r#"{"level"?: 1-9 (every heading of that level), "block"?: body paragraph index of one heading (default: the selected headings, else the one the caret is under)}; each becomes a new file beside the document"#)
            .when(create::why_not),
        CommandSpec::new("master.merge", "Merge Subdocuments", "Outlining › Master Document", create::merge)
            .params(r#"{"first"?: body paragraph index, "last"?: body paragraph index (default: the selection)}; the subdocuments linked there, and what is between them, become one new file; the old files stay"#)
            .when(|s| create::why_not(s).or_else(|| (links(&s.doc).len() < 2).then_some("the document doesn't have two subdocuments to merge"))),
        CommandSpec::new("master.insert", "Insert Subdocument", "Outlining › Master Document", insert)
            .params(r#"{"path": string (a document; linked, not copied)}"#),
        CommandSpec::new("master.unlink", "Unlink Subdocument", "Outlining › Master Document", unlink)
            .params(r#"{"block"?: body paragraph index (default: the selection's subdocuments), "all"?: bool (every subdocument)}"#)
            .when(|s| match (links(&s.doc).is_empty(), shown(&s.doc).is_empty()) {
                (false, _) => None,
                (true, false) => Some("hide the subdocuments first"),
                (true, true) => Some("the document has no subdocuments"),
            }),
        CommandSpec::new("master.show", "Show Subdocuments", "Outlining › Master Document", show)
            .params(r#"{"block"?: body paragraph index of one link (default: every subdocument)}"#)
            .when(|s| links(&s.doc).is_empty().then_some("the document has no subdocuments to show")),
        CommandSpec::new("master.hide", "Hide Subdocuments", "Outlining › Master Document", |s, _| {
            let caret = s.sel.focus.path.0.first().map_or(0, |b| *b as usize);
            let before = shown(&s.doc).iter().filter(|c| c.first < caret).map(|c| c.last.min(caret) - c.first).sum::<usize>();
            s.doc = with_links(&s.doc).into_owned();
            s.sel = Selection::caret(s.doc.clamp(&Pos::body(caret.saturating_sub(before), 0)));
            sel_result(s)
        })
        .when(|s| shown(&s.doc).is_empty().then_some("no subdocument is shown")),
        CommandSpec::new("master.subdocuments", "List Subdocuments", "Outlining › Master Document", |s, _| {
            let mut all: Vec<(usize, String, bool)> = links(&s.doc).into_iter().map(|(b, t)| (b, t, false)).collect();
            all.extend(shown(&s.doc).into_iter().map(|c| (c.first, c.link.target, true)));
            all.sort_by_key(|(block, ..)| *block);
            let list = all.into_iter().map(|(block, target, shown)| {
                let path = resolve(s, &target);
                let found = path.as_deref().is_some_and(readable);
                json!({"block": block, "target": target, "path": path, "found": found, "shown": shown})
            });
            Ok(json!({"subdocuments": list.collect::<Vec<_>>()}))
        })
        .pure(),
    ]
}

/// The body paragraphs that link a subdocument, with the link's target. One inside a chapter
/// that is shown belongs to that chapter.
fn links(doc: &Document) -> Vec<(usize, String)> {
    let shown = shown(doc);
    let target = |p: &Paragraph| p.objects.iter().find_map(|o| o.as_subdocument().map(str::to_string));
    let all = doc.body.iter().enumerate().filter_map(|(i, b)| b.as_para().and_then(target).map(|t| (i, t)));
    all.filter(|(i, _)| !shown.iter().any(|c| (c.first..=c.last).contains(i))).collect()
}

/// What the control around a shown chapter keeps, to put its link back.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Link {
    target: String,
    /// The text the link shows.
    text: String,
    /// The link's paragraph ends a section or holds something else too: it stays, without the
    /// link, below the chapter, and the link goes back into it at this offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept_at: Option<usize>,
}

/// A chapter shown in the body: its first and last blocks.
struct Shown {
    first: usize,
    last: usize,
    link: Link,
}

/// Starts the tag of the control around a shown chapter; its [`Link`] follows, as JSON.
const TAG: &str = "wordcraft.subdocument:";

/// The chapters shown in the body, in order.
fn shown(doc: &Document) -> Vec<Shown> {
    // By blocks, not `Document::control_ranges`: a chapter may start or end with a table.
    let events = control_events(&doc.body);
    let chapter = |(open, close, _): &(usize, usize, usize)| {
        let ControlEvent::Open { block, control, .. } = events.get(*open)? else { return None };
        let link = serde_json::from_str(control.tag.strip_prefix(TAG)?).ok()?;
        Some(Shown { first: *block, last: events.get(*close)?.block(), link })
    };
    let mut out: Vec<Shown> = pair_events(&events).0.iter().filter_map(chapter).collect();
    out.sort_by_key(|c| c.first);
    out
}

/// `doc` with a link in place of each chapter shown in it, and without the notes, comments and
/// text boxes that came with them: what a Word file of it holds.
pub fn with_links(doc: &Document) -> Cow<'_, Document> {
    let chapters = shown(doc);
    if chapters.is_empty() {
        return Cow::Borrowed(doc);
    }
    let mut out = doc.clone();
    let (mut notes, mut boxes, mut comments) = Default::default();
    for c in chapters.into_iter().rev() {
        let Link { target, text, kept_at } = c.link;
        let gone: Vec<Arc<Block>> = out.body.drain(c.first..=c.last).collect();
        super::tools::story_refs(&gone, &mut notes, &mut boxes, &mut comments);
        let link = InlineObject::subdocument(target, text);
        let kept = kept_at.filter(|_| out.body.get(c.first).is_some_and(|b| b.as_para().is_some()));
        if kept.is_none() {
            out.body.insert(c.first, Arc::new(Block::Para(Paragraph::new())));
        }
        if let Some(Block::Para(p)) = out.body.get_mut(c.first).map(Arc::make_mut) {
            let at = p.clamp(kept.unwrap_or(0));
            let props = p.props_at(at).clone();
            if let Err(e) = p.insert_object(at, link, &props) {
                log::error!("a subdocument's link can't be put back: {e}");
            }
        }
    }
    create::drop_comments(&mut out, comments);
    super::tools::prune_deleted_story_parts(&mut out, notes, boxes);
    Cow::Owned(out)
}

/// After command `id`: `Some(why)` if it changed a chapter that is shown, or took it apart. Its
/// file is where it is changed; a change here would be lost on the next save.
pub(crate) fn check_after(id: &str, before: &Document, after: &Document) -> Option<String> {
    // Updating fields works out page numbers and references for the book being shown, and a table of
    // contents marks the headings it lists with bookmarks: neither says anything new in a chapter.
    let updates = matches!(id, "references.updateFields" | "references.updateToc" | "references.toc" | "edit.undo" | "edit.redo" | "edit.undoTo");
    if updates || id.starts_with("master.") {
        return None;
    }
    let was = shown(before);
    if was.is_empty() {
        return None;
    }
    let now = shown(after);
    let same = was.len() == now.len()
        && was.iter().zip(&now).all(|(a, b)| {
            let (x, y) = (before.body.get(a.first..=a.last).unwrap_or_default(), after.body.get(b.first..=b.last).unwrap_or_default());
            a.link == b.link && x.len() == y.len() && x.iter().zip(y).all(|(x, y)| Arc::ptr_eq(x, y) || same_block(x, y))
        });
    (!same).then(|| format!("{id}: a subdocument shown here is changed in its own file; open it, or hide the subdocuments first"))
}

/// Whether two blocks hold the same, whatever their fields show: a caption put in above
/// renumbers the ones after it, in the chapters too.
fn same_block(a: &Block, b: &Block) -> bool {
    let bare = |x: &Block| {
        let mut x = x.clone();
        super::paste::each_para(&mut x, 0, &mut |p| {
            for o in &mut p.objects {
                if let InlineObject::Field { result, .. } = o {
                    result.clear();
                }
            }
        });
        x
    };
    a == b || bare(a) == bare(b)
}

/// Show the content of subdocuments in place of their links.
fn show(s: &mut Session, v: &Value) -> CmdResult {
    let mut picked = links(&s.doc);
    if let Some(block) = v.get("block").and_then(Value::as_u64) {
        picked.retain(|(b, _)| u64::try_from(*b) == Ok(block));
    }
    let chapters = read_chapters(s, picked)?;
    let count = chapters.len();
    for (block, target, doc) in chapters.into_iter().rev() {
        let Some(p) = s.doc.body.get(block).and_then(|b| b.as_para()).cloned() else { continue };
        let Some(k) = p.objects.iter().position(|o| o.as_subdocument() == Some(target.as_str())) else { continue };
        let text = p.objects.get(k).map(|o| o.plain_text().to_string()).unwrap_or_default();
        let at = p.text.match_indices(wordcraft_doc::para::OBJ).nth(k).map_or(0, |(i, _)| i);
        let alone = p.section.is_none() && p.text.len() == wordcraft_doc::para::OBJ.len_utf8();
        let link = Link { target, text, kept_at: (!alone).then_some(at) };
        let frag = brought_in(s, doc)?;
        let mut blocks = s.doc.adopt_fragment(&frag);
        frame(&mut blocks, &link)?;
        if alone {
            s.doc.body.remove(block);
        } else {
            s.doc.delete_range(&Pos::body(block, at), &Pos::body(block, at + wordcraft_doc::para::OBJ.len_utf8()))?;
        }
        s.doc.body.splice(block..block, blocks.into_iter().map(Arc::new));
        s.sel = Selection::caret(s.doc.clamp(&Pos::body(block, 0)));
    }
    let mut out = sel_result(s)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("shown".into(), json!(count));
    }
    Ok(out)
}

/// Chapter `doc`, with what it refers to brought into this document.
fn brought_in(s: &mut Session, doc: Document) -> Result<Fragment, CmdError> {
    let own = s.doc.numbering.clone();
    let mut frag = s.doc.adopt(doc);
    frag.record_radio_origin(0);
    s.remap_pasted_radio_forms(&mut frag)?;
    super::paste::unlink_sections(&mut frag.blocks);
    continue_heading_numbers(&own, &s.doc.numbering, &mut frag.blocks);
    Ok(frag)
}

/// Number a chapter's headings on from those before it: where it numbers them with a list the book
/// had too (`own`), the book's is used, not the copy that came with the chapter. Other lists start
/// anew in each chapter.
fn continue_heading_numbers(own: &Numbering, all: &Numbering, blocks: &mut [Block]) {
    let list = |of: &Numbering, id: u32| {
        let num = of.nums.iter().find(|n| n.id == id)?;
        let numbers = of.abstracts.iter().find(|a| a.id == num.abstract_id)?;
        // By the levels headings use, and what a reader sees of them: a save fills in the rest.
        let seen = |(i, l): (usize, &Level)| Some((i, l.style.clone()?, l.format, l.text.clone(), l.start));
        let levels: Vec<_> = numbers.levels.iter().enumerate().filter_map(seen).collect();
        (!levels.is_empty()).then(|| (levels, num.start_overrides.clone(), num.level_overrides.clone()))
    };
    let mut same: BTreeMap<u32, Option<u32>> = BTreeMap::new();
    let mut find = |id: u32| {
        *same.entry(id).or_insert_with(|| {
            let came = list(all, id)?;
            own.nums.iter().map(|n| n.id).find(|n| list(own, *n).as_ref() == Some(&came))
        })
    };
    for b in blocks {
        super::paste::each_para(b, 0, &mut |p| {
            if let Some(n) = p.props.numbering.as_mut()
                && let Some(ours) = find(n.num)
            {
                n.num = ours;
                p.touch();
            }
        });
    }
}

/// Put the control that keeps `link` around a chapter's `blocks`.
fn frame(blocks: &mut Vec<Block>, link: &Link) -> Result<(), CmdError> {
    if blocks.is_empty() {
        blocks.push(Block::Para(Paragraph::new()));
    }
    let tag = serde_json::to_string(link).map_err(|e| CmdError::Failed(e.to_string()))?;
    let control = ContentControl {
        tag: format!("{TAG}{tag}"),
        title: link.text.clone(),
        lock: ControlLock::SdtContentLocked,
        block: true,
        ..ContentControl::new(ControlKind::RichText)
    };
    match blocks.last_mut() {
        Some(Block::Para(p)) => {
            let (at, props) = (p.len(), p.props_at(p.len()).clone());
            p.insert_object(at, InlineObject::ControlEnd, &props)?;
        }
        Some(Block::Table(t)) => t.controls.close = t.controls.close.saturating_add(1),
        None => {}
    }
    match blocks.first_mut() {
        Some(Block::Para(p)) => {
            let props = p.props_at(0).clone();
            p.insert_object(0, InlineObject::ControlStart { control: Box::new(control) }, &props)?;
        }
        Some(Block::Table(t)) => t.controls.open.insert(0, control),
        None => {}
    }
    Ok(())
}

/// The documents `picked` links, each with its links named from this document's folder. All are
/// read before the first edit: a missing one leaves the document as it was.
fn read_chapters(s: &Session, picked: Vec<(usize, String)>) -> Result<Vec<(usize, String, Document)>, CmdError> {
    let read = |(block, target): (usize, String)| {
        let path = resolve(s, &target).ok_or_else(|| CmdError::Failed(format!("`{target}` is not a local file")))?;
        let mut doc = crate::io::open_path(&path).map_err(CmdError::Failed)?;
        relink(&mut doc, &path, s.path.as_deref());
        Ok((block, target, doc))
    };
    picked.into_iter().map(read).collect()
}

/// The file of the subdocument the caret is in or on, linked or shown.
pub fn at_caret(s: &Session) -> Result<PathBuf, String> {
    let at = &s.sel.focus;
    let block = at.path.0.first().filter(|_| at.story == StoryRef::Body).map(|b| *b as usize);
    let here = |first: usize, last: usize| block.is_some_and(|b| (first..=last).contains(&b));
    let linked = links(&s.doc).into_iter().find(|(b, _)| here(*b, *b)).map(|(_, target)| target);
    let target = linked.or_else(|| shown(&s.doc).into_iter().find(|c| here(c.first, c.last)).map(|c| c.link.target));
    let target = target.ok_or("put the caret on a subdocument to open it")?;
    resolve(s, &target).ok_or_else(|| format!("`{target}` is not a local file"))
}

/// The local file a link's target names, from the master document's folder.
fn resolve(s: &Session, target: &str) -> Option<PathBuf> {
    // A target is a URI: a relative one is percent-encoded as a `file:` one is.
    let named = if target.contains(':') { target.to_string() } else { percent_decode(target) };
    local_path(&named, s.path.as_deref())
}

fn readable(path: &Path) -> bool {
    crate::file_access::check_read(&path.to_string_lossy()).is_ok() && path.is_file()
}

/// `path` as a link's target in a document at `master`: relative to its folder when it is in or
/// under it, so the book can be moved or sent as a folder, else a `file:` URL.
fn target_for(path: &Path, master: Option<&Path>) -> String {
    let encode = |s: &str| {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => out.push(char::from(b)),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    };
    let below = master.and_then(Path::parent).and_then(|dir| path.strip_prefix(dir).ok());
    if let Some(rel) = below.filter(|r| r.components().all(|c| matches!(c, Component::Normal(_)))) {
        let parts: Vec<String> = rel.components().map(|c| encode(&c.as_os_str().to_string_lossy()).replace(':', "%3A")).collect();
        return parts.join("/");
    }
    let whole = path.to_string_lossy().replace('\\', "/");
    format!("file://{}{}", if whole.starts_with('/') { "" } else { "/" }, encode(&whole))
}

/// A link to the subdocument at `path`, shown as its file name.
fn link_to(path: &Path, master: Option<&Path>) -> InlineObject {
    let shown = path.file_name().map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy()).into_owned();
    InlineObject::subdocument(target_for(path, master), shown)
}

fn insert(s: &mut Session, v: &Value) -> CmdResult {
    let named = PathBuf::from(p::req_str(v, "path")?);
    let path = std::path::absolute(&named).map_err(|e| CmdError::Failed(format!("{}: {e}", named.display())))?;
    if s.path.as_deref().is_some_and(|own| std::path::absolute(own).is_ok_and(|own| own == path)) {
        return Err(CmdError::Failed("a document can't be its own subdocument".into()));
    }
    // Read once, so a link is never made to something that can't be opened.
    crate::io::open_path(&path).map_err(CmdError::Failed)?;
    let at = s.sel.focus.clone();
    let (StoryRef::Body, [block]) = (at.story, at.path.0.as_slice()) else {
        return Err(CmdError::Failed("put the caret in the body text, outside a table, to insert a subdocument".into()));
    };
    let mut block = *block as usize;
    let blank = |b: &Block| b.as_para().is_some_and(|p| p.text.is_empty() && p.section.is_none());
    if !s.doc.body.get(block).is_some_and(|b| blank(b)) {
        block += 1;
        s.doc.insert_block(StoryRef::Body, &DocPath::top(block), Block::Para(Paragraph::new()))?;
    }
    let master = s.path.as_deref().and_then(|p| std::path::absolute(p).ok());
    let link = link_to(&path, master.as_deref());
    s.doc.insert_object(&Pos::body(block, 0), link, &Default::default())?;
    // The caret goes on below the link, in a paragraph of its own.
    if s.doc.body.get(block + 1).is_none_or(|b| b.as_para().is_none()) {
        s.doc.insert_block(StoryRef::Body, &DocPath::top(block + 1), Block::Para(Paragraph::new()))?;
    }
    s.sel = Selection::caret(Pos::body(block + 1, 0));
    sel_result(s)
}

fn unlink(s: &mut Session, v: &Value) -> CmdResult {
    let mut picked = links(&s.doc);
    if let Some(block) = v.get("block").and_then(Value::as_u64) {
        picked.retain(|(b, _)| u64::try_from(*b) == Ok(block));
    } else if !p::bool(v, "all").unwrap_or(false) {
        let range = selected(s);
        picked.retain(|(i, _)| range.is_some_and(|(a, b)| (a..=b).contains(i)));
    }
    if picked.is_empty() {
        return Err(CmdError::Failed("select a subdocument to unlink".into()));
    }
    let count = picked.len();
    bring_in(s, picked)?;
    let mut out = sel_result(s)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("unlinked".into(), json!(count));
    }
    Ok(out)
}

/// The body blocks the selection reaches from and to.
fn selected(s: &Session) -> Option<(usize, usize)> {
    let (a, b) = s.sel.ordered();
    let top = |q: &Pos| (q.story == StoryRef::Body).then(|| q.path.0.first().copied()).flatten().map(|i| i as usize);
    top(&a).zip(top(&b))
}

/// Put the content of the subdocuments `picked` links in the place of their links.
fn bring_in(s: &mut Session, picked: Vec<(usize, String)>) -> Result<(), CmdError> {
    let chapters = read_chapters(s, picked)?;
    // From the last one up, so the blocks before it keep their places.
    for (block, _, doc) in chapters.into_iter().rev() {
        let frag = brought_in(s, doc)?;
        let end = s.doc.body.get(block).and_then(|b| b.as_para()).map_or(0, |q| q.text.len());
        let at = s.doc.delete_range(&Pos::body(block, 0), &Pos::body(block, end))?;
        s.doc.insert_fragment(&at, &frag)?;
        s.sel = Selection::caret(Pos::body(block, 0));
    }
    Ok(())
}

/// A chapter at `from` may be a master document too, its links relative to its own folder: name
/// them from the folder of the document they are going into. One that is no local file stays.
fn relink(doc: &mut Document, from: &Path, into: Option<&Path>) {
    for (block, target) in links(doc) {
        let named = if target.contains(':') { target.clone() } else { percent_decode(&target) };
        let Some(path) = local_path(&named, Some(from)) else { continue };
        let Ok(q) = doc.para_mut(StoryRef::Body, &DocPath::top(block)) else { continue };
        for o in &mut q.objects {
            if o.as_subdocument() == Some(target.as_str()) {
                *o = InlineObject::subdocument(target_for(&path, into), o.plain_text().to_string());
            }
        }
        q.touch();
    }
}

mod create;
#[cfg(test)]
mod tests;
