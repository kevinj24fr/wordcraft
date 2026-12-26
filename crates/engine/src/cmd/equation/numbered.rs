//! Numbered equations: a display equation with a number of its own at the right margin.
//!
//! The number is a `SEQ Equation` field, the one Insert Caption uses for the Equation label, so it
//! counts with those captions, a cross-reference can point at it and Word updates it. The
//! equation is centred in a table without borders, one row of three cells: an equation sharing a
//! line with other text is an inline one, with small fractions, and in a cell of its own it stays
//! a display equation.

use wordcraft_doc::props::{Align, Border, Borders, CharProps, ParaProps, VAlign};
use wordcraft_doc::{Block, Document, Paragraph, Path, StoryRef, Table, para_block};

use super::{
    Arg, CmdError, CmdResult, ImeEditOutcome, InlineObject, MNode, OBJ, Pos, Selection, Session, Value, check_nesting, edit_at, equation_at_caret,
    insert_nodes_as_equation, json, nodes_from, p, parse_linear, result, with_eq, without_number,
};
use crate::cmd::insert::{insert_block_at_caret, table_width_at_caret};
use crate::cmd::references::{SeqNumber, renumber};

/// The `SEQ` identifier of equation numbers, Word's own label for them.
const SEQUENCE: &str = "Equation";
/// Room for the number at each side, points: "(12.34)" in 12 pt text.
const NUMBER_WIDTH: f32 = 54.0;

/// Why no equation can be numbered at the caret: only the body's numbers are counted, keep their
/// chapter and can be referred to everywhere, so elsewhere one could stay empty or out of reach.
pub(super) fn uncounted(s: &Session) -> Option<&'static str> {
    (s.sel.focus.story != StoryRef::Body).then_some("equations are numbered in the body text only")
}

/// Insert a numbered equation, or number the one at the caret when it has its paragraph to itself.
pub(super) fn insert(s: &mut Session, v: &Value) -> CmdResult {
    let given = nodes_from(v);
    if given.is_none() && (p::str(v, "id").is_some() || p::str(v, "builtin").is_some()) {
        return Err(CmdError::Params("unknown equation".into()));
    }
    let edit = p::bool(v, "edit").unwrap_or(true);
    let result = match equation_at_caret(s).filter(|at| given.is_none() && alone_in_paragraph(s, at)) {
        Some(at) => number_existing(s, &at, v, edit)?,
        None => insert_new(s, given, v, edit)?,
    };
    renumber(s)?;
    Ok(result)
}

/// A new equation of `given`, else of the selected text, else an empty one.
fn insert_new(s: &mut Session, given: Option<Arg>, v: &Value, edit: bool) -> CmdResult {
    let nodes = given.unwrap_or_else(|| if s.sel.is_collapsed() { Arg::new() } else { parse_linear(s.selected_text().trim()) });
    s.math = None;
    let story = s.sel.focus.story;
    if is_numbered(s, &s.sel.focus)
        && let Some((table, ..)) = s.sel.focus.path.cell()
    {
        // Beside an equation numbered already, the new one goes on a line of its own below it.
        let below = table.with_last(table.last().saturating_add(1));
        if !matches!(s.doc.block(story, &below), Some(Block::Para(_))) {
            s.doc.insert_block(story, &below, Block::Para(Paragraph::new()))?;
        }
        s.sel = Selection::caret(Pos { story, path: below, off: 0 });
        s.touch();
    }
    let number = number_paragraph(s, v)?;
    let table = insert_table(s, Paragraph::new(), number)?;
    s.sel = Selection::caret(Pos { story, path: cell(&table, 1), off: 0 });
    insert_nodes_as_equation(s, nodes, &json!({"display": true, "edit": edit}))
}

/// Number the equation at `at`: what its paragraph holds, bookmarks too, moves into the table.
fn number_existing(s: &mut Session, at: &Pos, v: &Value, edit: bool) -> CmdResult {
    if is_numbered(s, at) {
        return Err(CmdError::Disabled("the equation is numbered already".into()));
    }
    // Moving it into the table is a deletion and an insertion, which would have to be tracked.
    if s.doc.settings.track_changes {
        return Err(CmdError::Disabled("turn off Track Changes to number an equation already in the document".into()));
    }
    // The table around it takes some of the nesting an equation may have.
    if let Some(InlineObject::Equation { math, .. }) = s.doc.para_at(at).and_then(|p| p.object_at(at.off)) {
        check_nesting(&[], &math.nodes, &Pos { path: cell(&at.path, 1), ..at.clone() })?;
    }
    s.math = None;
    let number = number_paragraph(s, v)?;
    let old = s.doc.para_mut(at.story, &at.path)?;
    let emptied = ParaProps { style: old.props.style.clone(), bidi: old.props.bidi, ..Default::default() };
    let mut moved = Paragraph { props: std::mem::replace(&mut old.props, emptied), ..Paragraph::new() };
    (moved.text, moved.runs, moved.objects) = (std::mem::take(&mut old.text), std::mem::take(&mut old.runs), std::mem::take(&mut old.objects));
    old.touch();
    s.sel = Selection::caret(Pos { off: 0, ..at.clone() });
    s.touch();
    let table = insert_table(s, moved, number)?;
    remove_emptied_paragraph(s, at.story, &table)?;
    let at = Pos { path: cell(&table, 1), ..at.clone() };
    with_eq(s, &at, |math, display| {
        // In linear form the number is text like the rest.
        if !math.linear {
            math.nodes = unnumbered(std::mem::take(&mut math.nodes));
        }
        *display = true;
    })?;
    s.sel = Selection::caret(if edit { at } else { Pos { off: at.off.saturating_add(OBJ.len_utf8()), ..at } });
    let shown = if edit { edit_at(s, None) } else { result(s) }?;
    s.set_ime_edit_outcome(ImeEditOutcome { classified: true, content_changed: true, state_changed: true, ..ImeEditOutcome::default() });
    Ok(shown)
}

/// The path of the paragraph in cell `i` of the one-row table at `table`.
fn cell(table: &Path, i: u32) -> Path {
    let mut path = table.0.clone();
    path.extend([0, i, 0]);
    Path(path)
}

/// The number's paragraph: `(`, the chapter number when asked for, the `SEQ` field, `)`; a tracked
/// insertion with Track Changes on, so that rejecting it leaves nothing that counts.
fn number_paragraph(s: &mut Session, v: &Value) -> Result<Paragraph, CmdError> {
    let mut props = CharProps::default();
    crate::cmd::mark_inline_insertion(s, &mut props);
    let mut para = Paragraph::new();
    para.insert_text(0, "(", &props)?;
    SeqNumber::from_params(SEQUENCE, v).append_to(&mut para, &props)?;
    para.insert_text(para.len(), ")", &props)?;
    Ok(para)
}

/// Is the equation at `at` all its paragraph holds, but for bookmark marks and spaces?
fn alone_in_paragraph(s: &Session, at: &Pos) -> bool {
    s.doc.para_at(at).is_some_and(|p| {
        p.text.chars().all(|c| c == OBJ || c.is_whitespace())
            && p.objects_with_offsets()
                .all(|(o, obj)| o == at.off || matches!(obj, InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. }))
    })
}

/// Is `at` in a table row with an equation number?
fn is_numbered(s: &Session, at: &Pos) -> bool {
    let Some((table, row, _)) = at.path.cell() else { return false };
    let Some(row) = s.doc.table(at.story, &table).and_then(|t| t.rows.get(row)) else { return false };
    row.cells.iter().flat_map(|c| &c.blocks).any(|b| matches!(&**b, Block::Para(p) if p.objects.iter().any(is_equation_number)))
}

/// An equation's number, as a cross-reference finds it.
pub(crate) struct NumberTarget {
    /// How the Cross-reference dialog lists it: the number, then the equation.
    pub shown: String,
    /// The number as the text shows it, "(2)" or "Eq. 2".
    pub number: String,
    /// Where that is in its paragraph.
    pub extent: std::ops::Range<usize>,
}

/// The equation number in the body paragraph at `path`: beside its equation in a table row, or in
/// one line with it, as in `E=mc^2`, a tab, `Eq. 1`. `None` for a paragraph without either.
pub(crate) fn target(doc: &Document, path: &Path) -> Option<NumberTarget> {
    let p = doc.para(StoryRef::Body, path)?;
    let field = p.objects_with_offsets().find(|(_, o)| is_equation_number(o)).map(|(off, _)| off)?;
    let in_line = p.objects.iter().find(|o| matches!(o, InlineObject::Equation { .. }));
    let (equation, extent) = match in_line {
        Some(equation) => (equation, number_extent(p, field)),
        None => (equation_in_row(doc, path)?, 0..p.len()),
    };
    let at = |off: usize| Pos { story: StoryRef::Body, path: path.clone(), off };
    let number = doc.copy_range(&at(extent.start), &at(extent.end)).plain_text().trim().to_string();
    let shown = format!("{number} {}", equation.plain_text()).trim_end().to_string();
    Some(NumberTarget { shown, number, extent })
}

/// The equation in the table row that holds the paragraph at `path`.
fn equation_in_row<'a>(doc: &'a Document, path: &Path) -> Option<&'a InlineObject> {
    let (table, row, _) = path.cell()?;
    let row = doc.table(StoryRef::Body, &table)?.rows.get(row)?;
    row.cells.iter().flat_map(|c| &c.blocks).find_map(|b| match &**b {
        Block::Para(p) => p.objects.iter().find(|o| matches!(o, InlineObject::Equation { .. })),
        Block::Table(_) => None,
    })
}

/// The number around the field at `field` in a line with its equation: from the last tab or
/// equation before the field, without the spaces there, to the field and a bracket closing it.
fn number_extent(p: &Paragraph, field: usize) -> std::ops::Range<usize> {
    let before = p.text.get(..field).unwrap_or_default();
    let after_tab = before.rfind('\t').map_or(0, |i| i.saturating_add(1));
    let equations = p.objects_with_offsets().filter(|(o, obj)| *o < field && matches!(obj, InlineObject::Equation { .. }));
    let after_equation = equations.last().map_or(0, |(o, _)| o.saturating_add(OBJ.len_utf8()));
    let from = after_tab.max(after_equation);
    let label = p.text.get(from..field).unwrap_or_default();
    let start = from.saturating_add(label.len().saturating_sub(label.trim_start().len()));
    let end = field.saturating_add(OBJ.len_utf8());
    let closing = p.text.get(end..).and_then(|rest| rest.chars().next()).filter(|c| matches!(c, ')' | ']'));
    start..end.saturating_add(closing.map_or(0, char::len_utf8))
}

/// Do the offsets `a` and `b` of `p` have only bookmark marks between them?
pub(crate) fn same_place(p: &Paragraph, a: usize, b: usize) -> bool {
    let (from, to) = (a.min(b), a.max(b));
    let marks = p
        .objects_with_offsets()
        .filter(|(o, obj)| (from..to).contains(o) && matches!(obj, InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. }))
        .count();
    marks.saturating_mul(OBJ.len_utf8()) == to.saturating_sub(from)
}

/// Is `o` a `SEQ Equation` field?
fn is_equation_number(o: &InlineObject) -> bool {
    let InlineObject::Field { instr, .. } = o else { return false };
    let mut words = instr.split_whitespace();
    words.next().is_some_and(|w| w.eq_ignore_ascii_case("SEQ")) && words.next().is_some_and(|w| w.eq_ignore_ascii_case(SEQUENCE))
}

/// `nodes` without the number typed in the equation itself (`#(1)`), which the field replaces.
fn unnumbered(mut nodes: Arg) -> Arg {
    if let [MNode::EqArr { rows }] = nodes.as_mut_slice() {
        let mut rows: Vec<Arg> = std::mem::take(rows).into_iter().map(without_number).collect();
        return if rows.len() == 1 { rows.pop().unwrap_or_default() } else { vec![MNode::EqArr { rows }] };
    }
    nodes
}

/// Insert the table at the caret, `equation` in its middle cell and `number` in its last; its path.
fn insert_table(s: &mut Session, equation: Paragraph, number: Paragraph) -> Result<Path, CmdError> {
    let at = crate::cmd::delete_selection(s)?;
    s.sel = Selection::caret(at.clone());
    s.touch();
    let bidi = s.doc.para_at(&at).is_some_and(|p| s.doc.styles.resolve_para(&p.props).bidi);
    let width = table_width_at_caret(s);
    // Two tables with nothing between them are one table in Word: keep a line between them.
    let above = at.path.last().checked_sub(1).map(|k| at.path.with_last(k));
    if at.off == 0 && above.is_some_and(|k| matches!(s.doc.block(at.story, &k), Some(Block::Table(_)))) {
        s.doc.insert_block(at.story, &at.path, Block::Para(Paragraph::new()))?;
        s.sel = Selection::caret(Pos { path: at.path.with_last(at.path.last().saturating_add(1)), ..at });
    }
    insert_block_at_caret(s, Block::Table(layout_table(width, bidi, equation, number)))
}

/// The borderless table: room for the number at both sides, so the equation is centred on the page.
/// In right-to-left text the cells run from the right, and the number stands at the left margin.
fn layout_table(width: f32, bidi: bool, equation: Paragraph, number: Paragraph) -> Table {
    let side = NUMBER_WIDTH.min(width / 4.0);
    let grid = [side, width - 2.0 * side, side];
    let mut t = Table::new(1, 3, width);
    t.props.style = Some("TableNormal".into());
    t.props.width = Some(width);
    t.props.fixed = true;
    t.props.bidi_visual = bidi;
    t.props.cell_margins = Some([0.0; 4]);
    // Explicit nil borders also override borders inherited from the document's table style.
    t.props.borders = Some(Borders::all(Border::default()));
    t.grid = grid.to_vec();
    let paras = [Paragraph::new(), equation, number];
    let outer = if bidi { Align::Left } else { Align::Right };
    for row in &mut t.rows {
        row.props.cant_split = true;
        for (((c, w), mut para), align) in row.cells.iter_mut().zip(grid).zip(paras.clone()).zip([Align::Left, Align::Center, outer]) {
            c.props.width = Some(w);
            c.props.valign = Some(VAlign::Center);
            // Left and right are the page's, whatever way the style's text runs.
            (para.props.align, para.props.bidi) = (Some(align), Some(false));
            // A style that indents paragraphs would push the equation off centre.
            (para.props.indent_first, para.props.indent_left, para.props.indent_right) = (Some(0.0), Some(0.0), Some(0.0));
            c.blocks = vec![para_block(para)];
        }
    }
    t
}

/// Take out the paragraph the equation was in, below the table now holding it, unless it ends a
/// section or keeps the table apart from another table or the end of the story.
fn remove_emptied_paragraph(s: &mut Session, story: StoryRef, table: &Path) -> Result<(), CmdError> {
    let below = |n: usize| table.with_last(table.last().saturating_add(n));
    let emptied = matches!(s.doc.block(story, &below(1)), Some(Block::Para(p)) if p.text.is_empty() && p.section.is_none());
    if emptied && matches!(s.doc.block(story, &below(2)), Some(Block::Para(_))) {
        s.doc.remove_block(story, &below(1))?;
    }
    Ok(())
}
