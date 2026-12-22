//! Master documents: a document that links its chapters, each kept in a file of its own. A link is
//! an object in a paragraph ([`InlineObject::subdocument`], DOCX's `w:subDoc`).
//!
//! A chapter's file is read only when a command here is run, never because a document was opened,
//! and only a local one: its path comes from the document (see [`local_path`]).

use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use wordcraft_doc::{Block, Document, InlineObject, Paragraph, Path as DocPath, Pos, StoryRef};

use super::sel_result;
use super::templates::{local_path, percent_decode};
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("master.insert", "Insert Subdocument", "Outlining › Master Document", insert)
            .params(r#"{"path": string (a document; linked, not copied)}"#),
        CommandSpec::new("master.unlink", "Unlink Subdocument", "Outlining › Master Document", unlink)
            .params(r#"{"block"?: body paragraph index (default: the selection's subdocuments), "all"?: bool (every subdocument)}"#)
            .when(|s| links(&s.doc).is_empty().then_some("the document has no subdocuments")),
        CommandSpec::new("master.subdocuments", "List Subdocuments", "Outlining › Master Document", |s, _| {
            let list = links(&s.doc).into_iter().map(|(block, target)| {
                let path = resolve(s, &target);
                let found = path.as_deref().is_some_and(readable);
                json!({"block": block, "target": target, "path": path, "found": found})
            });
            Ok(json!({"subdocuments": list.collect::<Vec<_>>()}))
        })
        .pure(),
    ]
}

/// The body paragraphs that link a subdocument, with the link's target.
fn links(doc: &Document) -> Vec<(usize, String)> {
    let target = |p: &Paragraph| p.objects.iter().find_map(|o| o.as_subdocument().map(str::to_string));
    doc.body.iter().enumerate().filter_map(|(i, b)| b.as_para().and_then(target).map(|t| (i, t))).collect()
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
        let (a, b) = s.sel.ordered();
        let top = |q: &Pos| (q.story == StoryRef::Body).then(|| q.path.0.first().copied()).flatten().map(|i| i as usize);
        let range = top(&a).zip(top(&b));
        picked.retain(|(i, _)| range.is_some_and(|(a, b)| (a..=b).contains(i)));
    }
    if picked.is_empty() {
        return Err(CmdError::Failed("select a subdocument to unlink".into()));
    }
    // Every chapter is read before the first edit: a missing one leaves the document as it was.
    let mut chapters = Vec::new();
    for (block, target) in picked {
        let path = resolve(s, &target).ok_or_else(|| CmdError::Failed(format!("`{target}` is not a local file")))?;
        let mut doc = crate::io::open_path(&path).map_err(CmdError::Failed)?;
        relink(&mut doc, &path, s.path.as_deref());
        chapters.push((block, doc));
    }
    let count = chapters.len();
    // From the last one up, so the blocks before it keep their places.
    for (block, doc) in chapters.into_iter().rev() {
        let mut frag = s.doc.adopt(doc);
        frag.record_radio_origin(0);
        s.remap_pasted_radio_forms(&mut frag)?;
        super::paste::unlink_sections(&mut frag.blocks);
        let end = s.doc.body.get(block).and_then(|b| b.as_para()).map_or(0, |q| q.text.len());
        let at = s.doc.delete_range(&Pos::body(block, 0), &Pos::body(block, end))?;
        s.doc.insert_fragment(&at, &frag)?;
        s.sel = Selection::caret(Pos::body(block, 0));
    }
    let mut out = sel_result(s)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("unlinked".into(), json!(count));
    }
    Ok(out)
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

#[cfg(test)]
mod tests;
