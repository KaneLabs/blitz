//! White space collapsing for an inline formatting context.
//!
//! White space is collapsed here (CSS Text §4.1.1) while recording a [`TextOffsetMap`], and the
//! final collapsed text and style runs are fed directly to Parley's [`StyleRunBuilder`] without
//! Parley rescanning the text.

use std::ops::Range;

use icu_properties::props::BidiClass;
use icu_properties::{CodePointMapData, CodePointMapDataBorrowed};
use parley::{
    Brush, InlineBox, LineBreakContext, LineBreakOverrideFn, StyleProperty, StyleRunBuilder,
    TextWrapMode, WhiteSpaceCollapse,
};

use super::offset_map::{TextOffsetMap, TextOffsetMapBuilder, UnitKind};
use super::{INLINE_BOX_CHAR, INLINE_EDGE_TEXT_LEN, WORD_JOINER};

const BIDI_CLASS: CodePointMapDataBorrowed<'static, BidiClass> =
    CodePointMapData::<BidiClass>::new();

/// U+200E LEFT-TO-RIGHT MARK, the mark of a left-to-right inline edge.
const LTR_MARK: char = '\u{200E}';
/// U+200F RIGHT-TO-LEFT MARK, the mark of a right-to-left inline edge.
const RTL_MARK: char = '\u{200F}';

/// Whether `c` is a segment break (CSS Text §4.1.1).
pub fn is_segment_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Whether Parley collapses `c` with the given `white-space-collapse`.
pub(crate) fn is_collapsible(mode: WhiteSpaceCollapse, c: char) -> bool {
    match mode {
        WhiteSpaceCollapse::Collapse => c.is_ascii_whitespace(),
        WhiteSpaceCollapse::PreserveBreaks => matches!(c, ' ' | '\t'),
        WhiteSpaceCollapse::Preserve | WhiteSpaceCollapse::BreakSpaces => false,
    }
}

/// The white space handling of the span a text node is in.
#[derive(Debug, Clone, Copy)]
pub struct WhiteSpace {
    /// `white-space-collapse`.
    pub collapse: WhiteSpaceCollapse,
    /// The space a collapsible run collapses to: U+3000 under `text-transform: full-width`.
    pub collapsed_space: &'static str,
    /// Whether `text-wrap-mode` is `wrap`.
    pub wrap: bool,
}

/// A collapsible run that will collapse to one space if content follows it.
struct Pending {
    /// The unit of the run's first character, which becomes the kept space.
    kept_unit: usize,
    /// The style of the span where the collapsible run started.
    style_index: u16,
    /// The parent of `style_index`, so a wrappable copy can be pushed as its sibling.
    parent_style_index: Option<u16>,
    space: &'static str,
    /// Whether the span where the run started allows wrapping.
    start_wrap: bool,
    /// Whether any span contributing whitespace to this run allows wrapping.
    wrap: bool,
}

/// An inline edge to place. One pushed while a collapsible run is pending is placed once the run
/// is resolved: after the run's space if the run is kept, as the run started before the edge.
struct Edge {
    style_index: u16,
    outer_style_index: u16,
    inline_box: InlineBox,
    is_start: bool,
    rtl: bool,
    /// The number of offset map units recorded before the edge was pushed. The units after
    /// them move along when the edge is placed.
    unit: usize,
}

/// A range of a text node's transformed text that `text-transform` made from source text of a
/// different length (`ß` → `SS`, a dropped combining mark, a full-width letter). Only its ends
/// map; text outside every change is its source, byte for byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChange {
    /// The byte range in the source text.
    pub source: Range<usize>,
    /// The byte range in the transformed text that `source` became.
    pub text: Range<usize>,
}

/// Collapses the white space of an inline formatting context's text and records where each
/// part of each source node (identified by `Id`) ended up in the layout text, pushing style
/// runs and inline boxes to a Parley [`StyleRunBuilder`].
pub struct WhiteSpaceCollapser<Id> {
    map: TextOffsetMapBuilder<Id>,
    /// The collapsed text committed so far (pending white space isn't).
    text: String,
    /// Whether no content has been committed since the start of the formatting context or the
    /// last preserved segment break, so that a collapsible run here is removed. Inline edges
    /// aren't content.
    at_line_start: bool,
    pending: Option<Pending>,
    /// The inline edges pushed while `pending` was, in order.
    deferred_edges: Vec<Edge>,
    /// The first of the current text node's changes not yet committed.
    next_change: usize,
}

impl<Id> Default for WhiteSpaceCollapser<Id> {
    fn default() -> Self {
        Self {
            map: TextOffsetMapBuilder::default(),
            text: String::new(),
            at_line_start: true,
            pending: None,
            deferred_edges: Vec::new(),
            next_change: 0,
        }
    }
}

impl<Id: Copy + Ord> WhiteSpaceCollapser<Id> {
    /// Creates a collapser that clears and reuses `text`'s allocation for the collapsed output.
    pub fn with_text(mut text: String) -> Self {
        text.clear();
        Self {
            text,
            ..Self::default()
        }
    }

    /// The collapsed text committed so far (not including pending collapsible white space).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the text so far is followed by pending collapsible white space.
    pub fn has_pending_whitespace(&self) -> bool {
        self.pending.is_some()
    }

    /// Collapses and pushes the content of the text node `node` under `style_index` (whose parent
    /// in `builder` is `parent_style_index`, or `None` for the root). `text` is `source` after
    /// `text-transform`, which reports where their lengths differ as `changes`, in order.
    #[allow(clippy::too_many_arguments)]
    pub fn push_text<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        style_index: u16,
        parent_style_index: Option<u16>,
        node: Id,
        source: &str,
        text: &str,
        changes: &[TextChange],
        white_space: WhiteSpace,
    ) {
        self.map.begin_node(node);
        if !text.is_empty() {
            self.next_change = 0;
            self.collapse(
                builder,
                style_index,
                parent_style_index,
                text,
                changes,
                white_space,
            );
        }
        self.map.end_node(source.len(), self.text.len());
    }

    /// Pushes text generated for `node` (e.g. a list marker), which has no source offsets.
    pub fn push_generated<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        style_index: u16,
        parent_style_index: Option<u16>,
        node: Id,
        text: &str,
        white_space: WhiteSpace,
    ) {
        let generated = TextChange {
            source: 0..0,
            text: 0..text.len(),
        };
        self.push_text(
            builder,
            style_index,
            parent_style_index,
            node,
            "",
            text,
            &[generated],
            white_space,
        );
    }

    /// Pushes a forced line break element (`<br>`) under `style_index`.
    pub fn push_line_break<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        style_index: u16,
        node: Id,
    ) {
        self.map.begin_node(node);
        self.drop_pending(builder);
        let start = self.text.len();
        self.map.push(UnitKind::Identity, 0, start);
        self.text.push('\n');
        builder.push_style_run(style_index, start..self.text.len());
        self.at_line_start = true;
        self.map.end_node(1, self.text.len());
    }

    /// Pushes an in-flow inline box under `style_index`.
    ///
    /// Flushes any pending collapsible white space, appends U+FFFC to the text, pushes the
    /// box to `builder` with its `index` set to that character's byte offset, and returns that
    /// byte offset.
    pub fn push_inline_box<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        style_index: u16,
        node: Id,
        inline_box: InlineBox,
    ) -> usize {
        self.map.begin_node(node);
        self.flush(builder);
        let index = self.text.len();
        self.map.push(UnitKind::Variable, 0, index);
        self.text.push(INLINE_BOX_CHAR);
        builder.push_style_run(style_index, index..self.text.len());
        builder.push_inline_box(InlineBox {
            index,
            ..inline_box
        });
        self.at_line_start = false;
        self.map.end_node(1, self.text.len());
        index
    }

    /// Pushes an in-flow inline box that takes up the room of an inline element's start
    /// (`is_start`) or end edge: its margin, border and padding on that side. Push the start edge
    /// before the element's content and the end edge after it. `styles` are the style of the
    /// edge and that of the element's parent.
    ///
    /// Like any inline element boundary, the edge is transparent to white space collapsing
    /// (CSS Text §4.1.1): a collapsible run pending when it is pushed carries on after it, and
    /// if the run is kept, its space goes before the edge. The edge isn't content, so a run
    /// at the start of a line is still removed after it.
    ///
    /// The edge's U+FFFC is glued to the element's content by a [`WORD_JOINER`] (after a start
    /// edge, before an end edge). Building with [`INLINE_EDGE_LINE_BREAKS`] then leaves no soft
    /// wrap opportunity between the edge and the content, so the edge stays on the content's
    /// line.
    ///
    /// On its other side, the U+FFFC has a left-to-right or right-to-left mark (`rtl`, styled as
    /// the parent, as it is outside the element). Give it the direction of the element's content
    /// (see [`content_direction`]), or the element's own if the content has no single one. Bidi
    /// reordering then places the edge at that end of the content, even next to content of the
    /// same direction outside the element. The edge's text is [`INLINE_EDGE_TEXT_LEN`] long, and
    /// doesn't belong to a source node in the offset map.
    ///
    /// An edge is an inline box, which breaks shaping (e.g. ligatures): only push an edge that
    /// may take up room.
    pub fn push_inline_edge<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        styles: (u16, u16),
        inline_box: InlineBox,
        is_start: bool,
        rtl: bool,
    ) {
        let edge = Edge {
            style_index: styles.0,
            outer_style_index: styles.1,
            inline_box,
            is_start,
            rtl,
            unit: self.map.len(),
        };
        if self.pending.is_some() {
            self.deferred_edges.push(edge);
        } else {
            self.place_edge(builder, edge);
        }
    }

    /// Records the position of an out-of-flow box (e.g. floated or absolutely positioned), which
    /// takes up no character in the text and does not end a collapsible run.
    ///
    /// An out-of-flow box is recorded after any collapsible space before it, in document order,
    /// though Parley anchors it before that space (see [`TextOffsetMap::layout_range`]).
    ///
    /// Returns its byte offset in the text committed so far.
    pub fn push_out_of_flow_box(&mut self, node: Id) -> usize {
        self.map.begin_node(node);
        let index = self.text.len();
        self.map.push(UnitKind::Variable, 0, index);
        self.map.end_node(1, index);
        index
    }

    /// Finishes the formatting context, dropping any white space at its end, and returns the
    /// collapsed layout text and its offset map.
    pub fn finish<B: Brush>(
        mut self,
        builder: &mut StyleRunBuilder<'_, B>,
    ) -> (String, TextOffsetMap<Id>) {
        self.drop_pending(builder);
        (self.text, self.map.finish())
    }

    fn collapse<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        style_index: u16,
        parent_style_index: Option<u16>,
        text: &str,
        changes: &[TextChange],
        white_space: WhiteSpace,
    ) {
        let mode = white_space.collapse;
        if !is_collapsible(mode, ' ') && !is_collapsible(mode, '\n') {
            // Preserved white space: only a preserved segment break drops a pending run.
            if text.starts_with(is_segment_break) {
                self.drop_pending(builder);
            }
            self.flush(builder);
            self.commit(
                builder,
                style_index,
                text,
                changes,
                0..text.len(),
                UnitKind::Identity,
            );
            return;
        }

        let mut pos = 0;
        while let Some(c) = text[pos..].chars().next() {
            let rest = &text[pos..];
            let run_len = rest
                .find(|c| !is_collapsible(mode, c))
                .unwrap_or(rest.len());
            if run_len > 0 {
                self.collapse_run(
                    changes,
                    pos,
                    c.len_utf8(),
                    run_len,
                    style_index,
                    parent_style_index,
                    white_space,
                );
                pos += run_len;
            } else if is_segment_break(c) {
                self.drop_pending(builder);
                self.commit(
                    builder,
                    style_index,
                    text,
                    changes,
                    pos..pos + c.len_utf8(),
                    UnitKind::Identity,
                );
                pos += c.len_utf8();
            } else {
                let mut len = content_len(rest, mode);
                // A lone space between content in this node is kept as is, so commit it with
                // the content around it rather than as a run of its own.
                if white_space.collapsed_space == " " {
                    while rest.as_bytes().get(len) == Some(&b' ') {
                        match content_len(&rest[len + 1..], mode) {
                            0 => break,
                            after => len += 1 + after,
                        }
                    }
                }
                self.flush(builder);
                self.commit(
                    builder,
                    style_index,
                    text,
                    changes,
                    pos..pos + len,
                    UnitKind::CollapsibleText,
                );
                pos += len;
            }
        }
    }

    /// Records a collapsible run at `pos` whose first character is `first_len` bytes long.
    #[allow(clippy::too_many_arguments)]
    fn collapse_run(
        &mut self,
        changes: &[TextChange],
        pos: usize,
        first_len: usize,
        run_len: usize,
        style_index: u16,
        parent_style_index: Option<u16>,
        white_space: WhiteSpace,
    ) {
        let source = source_at(changes, pos);
        if let Some(pending) = &mut self.pending {
            pending.wrap |= white_space.wrap;
            self.map.push(UnitKind::Variable, source, self.text.len());
            return;
        }
        let kept_unit = self.map.push(UnitKind::KeptSpace, source, self.text.len());
        self.pending = Some(Pending {
            kept_unit,
            style_index,
            parent_style_index,
            space: white_space.collapsed_space,
            start_wrap: white_space.wrap,
            wrap: white_space.wrap,
        });
        if first_len < run_len {
            let source = source_at(changes, pos + first_len);
            self.map.push(UnitKind::Variable, source, self.text.len());
        }
    }

    /// Resolves a pending run: it collapses to one space unless it is at the start of the
    /// formatting context or follows a preserved segment break, in which case it is removed.
    fn flush<B: Brush>(&mut self, builder: &mut StyleRunBuilder<'_, B>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if !self.at_line_start {
            self.push_space(builder, pending);
        }
        self.place_deferred_edges(builder);
    }

    /// Removes a pending run (before a preserved segment break or at the end of the formatting
    /// context), placing the edges pushed during it.
    fn drop_pending<B: Brush>(&mut self, builder: &mut StyleRunBuilder<'_, B>) {
        self.pending = None;
        self.place_deferred_edges(builder);
    }

    /// Commits the space a pending run collapses to.
    fn push_space<B: Brush>(&mut self, builder: &mut StyleRunBuilder<'_, B>, pending: Pending) {
        let style_index = if pending.wrap && !pending.start_wrap {
            builder.push_modified_style(
                pending.style_index,
                pending.parent_style_index,
                [StyleProperty::TextWrapMode(TextWrapMode::Wrap)],
            )
        } else {
            pending.style_index
        };
        let start = self.text.len();
        self.text.push_str(pending.space);
        builder.push_style_run(style_index, start..self.text.len());
        self.map.shift(pending.kept_unit + 1, pending.space.len());
    }

    fn place_deferred_edges<B: Brush>(&mut self, builder: &mut StyleRunBuilder<'_, B>) {
        if self.deferred_edges.is_empty() {
            return;
        }
        let mut edges = std::mem::take(&mut self.deferred_edges);
        for edge in edges.drain(..) {
            self.map.shift(edge.unit, INLINE_EDGE_TEXT_LEN);
            self.place_edge(builder, edge);
        }
        // Keep the allocation
        self.deferred_edges = edges;
    }

    fn place_edge<B: Brush>(&mut self, builder: &mut StyleRunBuilder<'_, B>, edge: Edge) {
        let mark = if edge.rtl { RTL_MARK } else { LTR_MARK };
        let start = self.text.len();
        // Each of the three characters is three bytes long
        let index = start + mark.len_utf8();
        let end = start + INLINE_EDGE_TEXT_LEN;
        if edge.is_start {
            self.text.push(mark);
            self.text.push(INLINE_BOX_CHAR);
            self.text.push(WORD_JOINER);
            builder.push_style_run(edge.outer_style_index, start..index);
            builder.push_style_run(edge.style_index, index..end);
        } else {
            self.text.push(WORD_JOINER);
            self.text.push(INLINE_BOX_CHAR);
            self.text.push(mark);
            let mark_index = end - mark.len_utf8();
            builder.push_style_run(edge.style_index, start..mark_index);
            builder.push_style_run(edge.outer_style_index, mark_index..end);
        }
        builder.push_inline_box(InlineBox {
            index,
            ..edge.inline_box
        });
    }

    /// Commits `text[range]` unchanged, mapping the parts outside `changes` as `exact`.
    fn commit<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        style_index: u16,
        text: &str,
        changes: &[TextChange],
        range: Range<usize>,
        exact: UnitKind,
    ) {
        let (base, start) = (self.text.len(), range.start);
        let layout = |at: usize| base + at - start;
        // Changes before `range` were in collapsed white space.
        let mut next = self.next_change;
        while changes
            .get(next)
            .is_some_and(|change| change.text.start < start)
        {
            next += 1;
        }
        let starts_change = |next: usize, at: usize| {
            changes
                .get(next)
                .is_some_and(|change| change.text.start == at)
        };
        if !starts_change(next, start) {
            match changes.get(change_around(changes, start)) {
                Some(change) if change.text.start < start && start < change.text.end => {
                    self.map
                        .push(UnitKind::Variable, change.source.end, layout(start));
                    if change.text.end < range.end && !starts_change(next, change.text.end) {
                        self.map
                            .push(exact, change.source.end, layout(change.text.end));
                    }
                }
                _ => {
                    self.map
                        .push(exact, source_at(changes, start), layout(start));
                }
            }
        }
        // A change that takes up no text belongs to the text before it.
        while let Some(change) = changes.get(next).filter(|change| {
            change.text.start < range.end
                || (change.text.is_empty() && change.text.start == range.end)
        }) {
            next += 1;
            self.map.push(
                UnitKind::Variable,
                change.source.start,
                layout(change.text.start),
            );
            if change.text.end < range.end && !starts_change(next, change.text.end) {
                self.map
                    .push(exact, change.source.end, layout(change.text.end));
            }
        }
        self.next_change = next;
        self.push_out(builder, style_index, &text[range]);
    }

    fn push_out<B: Brush>(
        &mut self,
        builder: &mut StyleRunBuilder<'_, B>,
        style_index: u16,
        text: &str,
    ) {
        let start = self.text.len();
        self.text.push_str(text);
        builder.push_style_run(style_index, start..self.text.len());
        self.at_line_start = text.ends_with(is_segment_break);
    }
}

/// The line break override to build an inline formatting context with when it has inline
/// edges (see [`WhiteSpaceCollapser::push_inline_edge`]); pass it to
/// [`StyleRunBuilder::set_line_break_override`].
///
/// Parley gives every inline box a soft wrap opportunity on both sides. This removes those next
/// to a [`WORD_JOINER`], which keep an edge on the line of the content it is glued to, and those
/// between a directional mark and an inline box after it. The soft wrap opportunity before a
/// start edge is then that of the text before its mark: a mark doesn't take one of its own
/// (UAX #14 LB9), and a word joiner prohibits one on either side (LB11).
pub static INLINE_EDGE_LINE_BREAKS: &LineBreakOverrideFn =
    &(inline_edge_line_breaks as fn(LineBreakContext) -> Option<bool>);

fn inline_edge_line_breaks(context: LineBreakContext) -> Option<bool> {
    let (before, after) = (context.before, context.after);
    let glued = before == WORD_JOINER
        || after == WORD_JOINER
        || (matches!(before, LTR_MARK | RTL_MARK) && after == INLINE_BOX_CHAR);
    glued.then_some(false)
}

/// The direction of the content of an inline element, given as its pieces of text in order, for
/// its edges (see [`WhiteSpaceCollapser::push_inline_edge`]): that of the content's first and
/// last strong characters if they agree, `Some(true)` for right-to-left and `Some(false)` for
/// left-to-right. `None` if there are none or they disagree, or if explicit bidi formatting or a
/// paragraph separator makes the direction a matter of more than the characters.
pub fn content_direction<'a>(content: impl IntoIterator<Item = &'a str>) -> Option<bool> {
    let (mut first, mut last) = (None, None);
    for c in content.into_iter().flat_map(str::chars) {
        let class = BIDI_CLASS.get(c);
        let rtl = if class == BidiClass::LeftToRight {
            false
        } else if class == BidiClass::RightToLeft || class == BidiClass::ArabicLetter {
            true
        } else if [
            BidiClass::ParagraphSeparator,
            BidiClass::LeftToRightEmbedding,
            BidiClass::LeftToRightOverride,
            BidiClass::RightToLeftEmbedding,
            BidiClass::RightToLeftOverride,
            BidiClass::PopDirectionalFormat,
            BidiClass::FirstStrongIsolate,
            BidiClass::LeftToRightIsolate,
            BidiClass::RightToLeftIsolate,
            BidiClass::PopDirectionalIsolate,
        ]
        .contains(&class)
        {
            return None;
        } else {
            continue;
        };
        if first.is_none() {
            first = Some(rtl);
        }
        last = Some(rtl);
    }
    first.filter(|&first| last == Some(first))
}

/// The index of the last change starting at or before `pos`, or `changes.len()` if none does.
#[inline]
fn change_around(changes: &[TextChange], pos: usize) -> usize {
    changes
        .partition_point(|change| change.text.start <= pos)
        .checked_sub(1)
        .unwrap_or(changes.len())
}

/// The source offset of the transformed text offset `pos`.
#[inline]
fn source_at(changes: &[TextChange], pos: usize) -> usize {
    match changes.get(change_around(changes, pos)) {
        None => pos,
        Some(change) if pos < change.text.end => {
            if pos == change.text.start {
                change.source.start
            } else {
                change.source.end
            }
        }
        Some(change) => change.source.end + (pos - change.text.end),
    }
}

/// The length of the content (neither collapsible white space nor a segment break) at the
/// start of `text`.
fn content_len(text: &str, mode: WhiteSpaceCollapse) -> usize {
    text.find(|c| is_collapsible(mode, c) || is_segment_break(c))
        .unwrap_or(text.len())
}
