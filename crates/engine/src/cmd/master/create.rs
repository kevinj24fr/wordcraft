//! Create Subdocument: a heading and what is under it move into a file of their own beside the
//! master document, and a link takes their place. Merge Subdocuments does the same with chapters
//! that have files already, brought in first.
//!
//! Every chapter is made before a file is written, and every file is written before the document
//! changes: when anything fails, the document is as it was and the files made are removed again.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::control::{ControlEvent, control_events, pair_events};
use wordcraft_doc::section::HeaderSet;
use wordcraft_doc::{Block, Document, InlineObject, Paragraph, PartKind, Pos, SectionProps};
use wordcraft_layout::outline::{self as ol, BODY};

use super::super::references::FieldCode;
use super::super::sel_result;
use super::super::tools::{for_each_para, prune_deleted_story_parts, story_refs};
use super::{link_to, links, resolve, selected, shown};
use crate::{CmdError, CmdResult, Selection, Session};

/// The longest file name made from a heading, in characters, without its extension.
const MAX_NAME: usize = 80;

/// Why this document can't be split into subdocuments now.
pub(super) fn why_not(s: &Session) -> Option<&'static str> {
    let Some(path) = &s.path else { return Some("save the document first: its subdocuments are saved beside it") };
    if !crate::io::keeps_subdocuments(&path.to_string_lossy()) {
        return Some("save the document as a Word document first: other formats don't keep links to subdocuments");
    }
    if s.password.is_some() {
        return Some("the document has a password, which its subdocuments would be saved without");
    }
    if s.doc.settings.protection.is_some() {
        return Some("stop protection first");
    }
    (!shown(&s.doc).is_empty()).then_some("hide the subdocuments first")
}

/// The body blocks `first..end` that become one subdocument.
#[derive(Clone, Copy)]
struct Range {
    first: usize,
    end: usize,
}

pub(super) fn create(s: &mut Session, v: &Value) -> CmdResult {
    let ranges = picked(s, v)?;
    let names: Vec<String> = ranges.iter().map(|r| heading(&s.doc, r.first)).collect();
    let (files, crossing) = split_off(s, &ranges, &names)?;
    s.status = match (files.len(), crossing) {
        (1, 0) => "The subdocument was saved beside this document.".into(),
        (n, 0) => format!("{n} subdocuments were saved beside this document."),
        (n, c) => format!("Subdocuments saved: {n}. Cross-references that now lead to another file: {c}."),
    };
    let mut out = sel_result(s)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("created".into(), json!(files));
        o.insert("crossReferences".into(), json!(crossing));
    }
    Ok(out)
}

/// Make one new file of the subdocuments linked in the selection, as this document shows them,
/// with what is between them. Their own files stay as they are.
pub(super) fn merge(s: &mut Session, v: &Value) -> CmdResult {
    let index = |key: &str| v.get(key).and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());
    let range = index("first").zip(index("last")).or_else(|| selected(s));
    let mut picked = links(&s.doc);
    picked.retain(|(i, _)| range.is_some_and(|(a, b)| (a..=b).contains(i)));
    let (Some((first, target)), Some((last, _)), true) = (picked.first().cloned(), picked.last().cloned(), picked.len() > 1) else {
        return Err(CmdError::Failed("select two or more subdocuments to merge".into()));
    };
    let name = resolve(s, &target).and_then(|p| p.file_stem().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    let count = picked.len();
    let after = s.doc.body.len().saturating_sub(last + 1);
    super::bring_in(s, picked)?;
    let whole = Range { first, end: s.doc.body.len().saturating_sub(after) };
    let (files, crossing) = split_off(s, &[whole], &[name])?;
    s.status = format!("{count} subdocuments were merged into a new file. Their own files were kept.");
    let mut out = sel_result(s)?;
    if let Some(o) = out.as_object_mut() {
        o.insert("merged".into(), json!(count));
        o.insert("created".into(), json!(files));
        o.insert("crossReferences".into(), json!(crossing));
    }
    Ok(out)
}

/// Move each of `ranges` into a new file beside the document, named after the one of `names`, and
/// put a link in its place. Returns the files, and how many references now lead to another one.
fn split_off(s: &mut Session, ranges: &[Range], names: &[String]) -> Result<(Vec<PathBuf>, usize), CmdError> {
    let master = s.path.as_deref().and_then(|p| std::path::absolute(p).ok());
    let folder = master.as_deref().and_then(Path::parent);
    let folder = folder.ok_or_else(|| CmdError::Failed("the document has no folder to save subdocuments in".into()))?;
    for r in ranges {
        check_whole(&s.doc, *r)?;
    }
    let crossing = crossing_references(&s.doc, ranges);
    let chapters: Vec<(String, Document)> = ranges.iter().zip(names).map(|(r, name)| (name.clone(), chapter(&s.doc, *r))).collect();
    let files = write_all(folder, &chapters)?;
    // From the last one up, so the blocks before it keep their places.
    for (r, path) in ranges.iter().zip(&files).rev() {
        if let Err(e) = put_link(&mut s.doc, *r, link_to(path, master.as_deref())) {
            crate::io::remove_made(&files);
            return Err(e);
        }
    }
    if let Some(r) = ranges.first() {
        s.sel = Selection::caret(s.doc.clamp(&Pos::body(r.first, 0)));
    }
    Ok((files, crossing))
}

/// The headings to split at: every one of `level`, else `block`, else those selected at the level
/// of the first (or higher), else the one the caret is under.
fn picked(s: &Session, v: &Value) -> Result<Vec<Range>, CmdError> {
    let levels = ol::levels(&s.doc);
    let level = |i: usize| levels.get(i).copied().unwrap_or(BODY);
    let is_heading = |i: usize| level(i) < BODY && !heading(&s.doc, i).is_empty();
    let range = |first: usize| Range { first, end: ol::subtree_end(&levels, first) };
    let none = |why: &str| Err(CmdError::Failed(why.into()));
    if let Some(l) = v.get("level") {
        let Some(l) = l.as_u64().filter(|l| (1..=9).contains(l)) else { return Err(CmdError::Params("`level` must be 1–9".into())) };
        let all: Vec<Range> = (0..levels.len()).filter(|i| u64::from(level(*i)) == l && is_heading(*i)).map(range).collect();
        return if all.is_empty() { none("the document has no heading of that level") } else { Ok(all) };
    }
    if let Some(b) = v.get("block") {
        let b = b.as_u64().and_then(|b| usize::try_from(b).ok()).filter(|b| is_heading(*b));
        return b.map(|b| vec![range(b)]).ok_or_else(|| CmdError::Params("`block` is not a heading with text in it".into()));
    }
    let Some((i0, i1)) = super::super::outline::selected_blocks(s) else { return none("put the caret in the body text, under a heading") };
    let selected: Vec<usize> = (i0..=i1.min(levels.len().saturating_sub(1))).filter(|i| is_heading(*i)).collect();
    let Some(&first) = selected.first() else {
        let above = (0..=i0).rev().find(|i| is_heading(*i));
        return above.map_or_else(|| none("there is no heading here to make a subdocument from"), |i| Ok(vec![range(i)]));
    };
    Ok(selected.into_iter().filter(|i| level(*i) <= level(first)).map(range).collect())
}

/// The text of heading `block`, on one line.
fn heading(doc: &Document, block: usize) -> String {
    let text = doc.body.get(block).and_then(|b| b.as_para()).map(Paragraph::plain_text).unwrap_or_default();
    text.replace(wordcraft_doc::para::OBJ, " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `Err` when something starts in `r` and ends outside it, or the other way round: half of it
/// would be left in each file.
fn check_whole(doc: &Document, r: Range) -> Result<(), CmdError> {
    let blocks: wordcraft_doc::Blocks = doc.body.get(r.first..r.end).unwrap_or_default().to_vec();
    let events = control_events(&doc.body);
    let around = pair_events(&events).0.iter().any(|(open, close, _)| {
        let at = |i: &usize| events.get(*i).map_or(0, ControlEvent::block);
        let inside = at(open) >= r.first && at(close) < r.end;
        !inside && at(open) <= r.first && at(close) + 1 >= r.end
    });
    let mut half = (around || !pair_events(&control_events(&blocks)).1.is_empty()).then_some("a content control");
    let (mut fields, mut marks) = (0i32, HashMap::<(&str, String), i32>::new());
    for_each_para(&blocks, |p| {
        for o in &p.objects {
            let (what, name, by) = match o {
                InlineObject::FieldStart { .. } => {
                    fields += 1;
                    continue;
                }
                InlineObject::FieldEnd => {
                    fields -= 1;
                    continue;
                }
                InlineObject::BookmarkStart { name } => ("a bookmark", name.clone(), 1),
                InlineObject::BookmarkEnd { name } => ("a bookmark", name.clone(), -1),
                InlineObject::CommentStart { id } => ("a comment", id.to_string(), 1),
                InlineObject::CommentEnd { id } => ("a comment", id.to_string(), -1),
                InlineObject::PermStart { id, .. } => ("an editing exception", id.to_string(), 1),
                InlineObject::PermEnd { id } => ("an editing exception", id.to_string(), -1),
                _ => continue,
            };
            *marks.entry((what, name)).or_default() += by;
        }
    });
    if fields != 0 {
        half = Some("a field");
    }
    let half = half.or_else(|| marks.iter().find(|(_, n)| **n != 0).map(|((what, _), _)| *what));
    match half {
        Some(what) => Err(CmdError::Failed(format!("“{}” can't be a subdocument: {what} reaches past its end or start", heading(doc, r.first)))),
        None => Ok(()),
    }
}

/// How many cross-references and links lead from one of `ranges`, or the rest of the document, to
/// another. A table of contents isn't counted: it is made again from the headings shown.
fn crossing_references(doc: &Document, ranges: &[Range]) -> usize {
    let home = |i: usize| ranges.iter().position(|r| (r.first..r.end).contains(&i));
    let homes: HashMap<String, Option<usize>> =
        doc.bookmarks().into_iter().filter_map(|(name, pos)| Some((name.to_lowercase(), home(*pos.path.0.first()? as usize)))).collect();
    let mut count = 0;
    for (i, b) in doc.body.iter().enumerate() {
        let mut to = |name: &str| {
            let name = name.to_lowercase();
            count += usize::from(!name.starts_with("_toc") && homes.get(&name).is_some_and(|h| *h != home(i)));
        };
        for_each_para(std::slice::from_ref(b), |p| {
            for o in &p.objects {
                let (InlineObject::Field { instr, .. } | InlineObject::FieldStart { instr, .. }) = o else { continue };
                let f = FieldCode::parse(instr);
                match f.name.as_str() {
                    "REF" | "PAGEREF" | "NOTEREF" => f.args.first().into_iter().for_each(|a| to(a)),
                    "HYPERLINK" => f.switches.iter().filter(|(c, _)| *c == 'l').filter_map(|(_, a)| a.as_deref()).for_each(&mut to),
                    _ => {}
                }
            }
            let mut last = None;
            for run in &p.runs {
                let link = run.props.link.as_deref().and_then(|l| l.strip_prefix('#'));
                if link != last {
                    link.into_iter().for_each(&mut to);
                }
                last = link;
            }
        });
    }
    count
}

/// The document of blocks `r` of `doc`: its styles, lists, settings and page setup, and nothing of
/// the text around them.
fn chapter(doc: &Document, r: Range) -> Document {
    let mut out = doc.clone();
    let sections = doc.sections();
    let (first, last) = (doc.section_index_of(r.first), doc.section_index_of(r.end.saturating_sub(1)));
    // The headers and footers a section goes on with from the one before come along with it.
    let whole = |i: usize| {
        let mut sect: SectionProps = sections.get(i).map(|(_, p)| (*p).clone()).unwrap_or_default();
        for (_, before) in sections.get(..i).unwrap_or_default().iter().rev() {
            fill(&mut sect.headers, &before.headers);
            fill(&mut sect.footers, &before.footers);
        }
        sect
    };
    out.last_section = if first == last { whole(last) } else { sections.get(last).map(|(_, p)| (*p).clone()).unwrap_or_default() };
    let after = out.body.split_off(r.end.min(out.body.len()));
    let mut gone = after;
    gone.extend(out.body.drain(..r.first.min(out.body.len())));
    if let Some(Block::Para(p)) = out.body.last_mut().map(Arc::make_mut) {
        p.section = None;
    }
    if out.body.len() > 1 && out.body.last().is_some_and(|b| is_bare(b)) && ends_section(doc, r) {
        // It held nothing but the end of the section, which stays in the master document.
        out.body.pop();
    }
    if !out.body.last().is_some_and(|b| b.as_para().is_some()) {
        out.body.push(Arc::new(Block::Para(Paragraph::new())));
    }
    if first != last
        && let Some(Block::Para(p)) = out.body.iter_mut().find(|b| b.as_para().is_some_and(|p| p.section.is_some())).map(Arc::make_mut)
    {
        p.section = Some(Box::new(whole(first)));
    }
    drop_unused(&mut out, &gone);
    out.core.title = heading(doc, r.first);
    out
}

fn fill(set: &mut HeaderSet, from: &HeaderSet) {
    set.default = set.default.or(from.default);
    set.first = set.first.or(from.first);
    set.even = set.even.or(from.even);
}

/// An empty paragraph.
fn is_bare(b: &Block) -> bool {
    b.as_para().is_some_and(|p| p.text.is_empty())
}

/// Whether the last block of `r` ends a section.
fn ends_section(doc: &Document, r: Range) -> bool {
    doc.body.get(r.end.saturating_sub(1)).and_then(|b| b.as_para()).is_some_and(|p| p.section.is_some())
}

/// Take out what only the blocks `gone` used: their notes, text boxes, comments and pictures, and
/// the headers and footers of sections that are not here.
fn drop_unused(doc: &mut Document, gone: &wordcraft_doc::Blocks) {
    let (mut notes, mut boxes, mut comments) = Default::default();
    story_refs(gone, &mut notes, &mut boxes, &mut comments);
    drop_comments(doc, comments);
    prune_deleted_story_parts(doc, notes, boxes);
    let used: HashSet<u32> = doc
        .sections()
        .iter()
        .flat_map(|(_, p)| [p.headers.default, p.headers.first, p.headers.even, p.footers.default, p.footers.first, p.footers.even])
        .flatten()
        .collect();
    doc.parts.retain(|id, p| !matches!(p.kind, PartKind::Header | PartKind::Footer) || used.contains(id));
    doc.prune_text_boxes();
    let blocks = |b: &wordcraft_doc::Blocks| b.iter().map(|b| (**b).clone()).collect::<Vec<Block>>();
    let mut kept = doc.media_of_blocks(&blocks(&doc.body));
    for part in doc.parts.values() {
        kept.extend(doc.media_of_blocks(&blocks(&part.blocks)));
    }
    for key in doc.media_of_blocks(&blocks(gone)).into_keys() {
        if !kept.contains_key(&key) {
            doc.media.remove(&key);
        }
    }
}

/// Take out comments `ids` with the replies to them.
pub(super) fn drop_comments(doc: &mut Document, mut ids: HashSet<u32>) {
    loop {
        let replies: Vec<u32> =
            doc.comments.iter().filter(|(id, c)| !ids.contains(id) && c.parent.is_some_and(|p| ids.contains(&p))).map(|(id, _)| *id).collect();
        if replies.is_empty() {
            break;
        }
        ids.extend(replies);
    }
    for id in ids {
        if let Some(c) = doc.comments.remove(&id) {
            doc.parts.remove(&c.part);
        }
    }
}

/// Save `chapters` in `folder`, each under a name made from the one given that no file has yet.
fn write_all(folder: &Path, chapters: &[(String, Document)]) -> Result<Vec<PathBuf>, CmdError> {
    let mut files: Vec<PathBuf> = Vec::new();
    for (name, doc) in chapters {
        match crate::io::save_new(folder, &file_stem(name), "docx", doc) {
            Ok(path) => files.push(path),
            Err(e) => {
                crate::io::remove_made(&files);
                return Err(CmdError::Failed(e));
            }
        }
    }
    Ok(files)
}

/// `heading` as a file name every system takes, without an extension.
fn file_stem(heading: &str) -> String {
    let safe = |c: char| if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '%' | '#') { ' ' } else { c };
    let clean: String = heading.chars().map(safe).collect();
    let short: String = clean.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_NAME).collect();
    let stem = short.trim_matches([' ', '.']);
    match stem {
        "" => "Subdocument".into(),
        s if crate::file_access::is_device_name(s) => format!("Subdocument {s}"),
        s => s.into(),
    }
}

/// Put `link` in the place of the blocks `r`. A section that ends with them still ends there.
fn put_link(doc: &mut Document, r: Range, link: InlineObject) -> Result<(), CmdError> {
    let gone: wordcraft_doc::Blocks = doc.body.drain(r.first..r.end).collect();
    let mut p = Paragraph::new();
    if let Some(Block::Para(last)) = gone.last().map(|b| &**b)
        && last.section.is_some()
    {
        if last.text.is_empty() {
            p = last.clone();
        }
        p.section = last.section.clone();
    }
    let props = p.props_at(0).clone();
    p.insert_object(0, link, &props)?;
    doc.body.insert(r.first, Arc::new(Block::Para(p)));
    let (mut notes, mut boxes, mut comments) = Default::default();
    story_refs(&gone, &mut notes, &mut boxes, &mut comments);
    drop_comments(doc, comments);
    prune_deleted_story_parts(doc, notes, boxes);
    Ok(())
}

#[cfg(test)]
mod tests;
