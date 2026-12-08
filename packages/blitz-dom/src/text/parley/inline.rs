use blitz_traits::node_id::NodeId;
use parley::ContentWidths;
use parley_web::INLINE_EDGE_TEXT_LEN;

use super::TextBrush;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineLayoutBoxKind {
    Inline,
    Floated,
    Absolute,
}

#[derive(Clone, Copy)]
pub(crate) struct InlineLayoutBox {
    pub node_id: NodeId,
    pub text_index: usize,
    pub kind: InlineLayoutBoxKind,
}

/// Ids of the inline boxes of [`InlineEdge`]s have this bit set, and the edge's index in
/// [`TextLayout`]'s edges in the low bits. In a node id, this bit is the top bit of the slot's
/// version, which it would take over a billion reuses of the slot to reach.
const INLINE_EDGE_BOX_ID: u64 = 1 << 63;

/// The edge (margin, border and padding) on one side of a non-atomic inline element.
///
/// The element is a style span of its inline formatting context, which has no box of its own.
/// Each edge that can take up room instead has a zero-height inline box in the text, which
/// Parley's line breaking and bidi reordering place next to the element's content: the start
/// edge before the content's first fragment, the end edge after its last fragment
/// (`box-decoration-break: slice`).
#[derive(Clone, Debug)]
pub struct InlineEdge {
    pub(crate) node_id: NodeId,
    /// Whether this edge is the element's left side, so that its margin is on the left of the
    /// box: its start edge if the element's content is left-to-right and its end edge if it is
    /// right-to-left, as bidi reordering puts them there. If the content has no single
    /// direction, the element's `direction` decides.
    pub(crate) is_left: bool,
    /// The width of the edge's margin in CSS px (the rest of the box is border and padding), set
    /// by layout.
    pub(crate) margin: f32,
    /// The byte index in the text of the edge's characters (see [`INLINE_EDGE_TEXT_LEN`]).
    pub(crate) text_start: usize,
}

impl InlineEdge {
    pub(crate) fn new(node_id: NodeId, is_left: bool) -> Self {
        Self {
            node_id,
            is_left,
            margin: 0.0,
            text_start: 0,
        }
    }

    /// The id of the inline box of the edge at `index` in a [`TextLayout`]'s edges.
    pub(crate) fn box_id(index: usize) -> u64 {
        INLINE_EDGE_BOX_ID | index as u64
    }

    /// The index in a [`TextLayout`]'s edges of the edge whose inline box has id `box_id`, if it
    /// is an edge's box rather than an atomic inline's.
    pub(crate) fn index(box_id: u64) -> Option<usize> {
        (box_id & INLINE_EDGE_BOX_ID != 0).then_some((box_id & !INLINE_EDGE_BOX_ID) as usize)
    }

    /// The inline element this is an edge of.
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    /// The part of the edge's inline box that is the element's border and padding, the rest
    /// being its margin, from the box's `x` and `width` in layout units (as in a
    /// [`PositionedInlineBox`](parley::PositionedInlineBox)).
    pub fn border_and_padding(&self, x: f32, width: f32, scale: f32) -> std::ops::Range<f32> {
        let margin = self.margin * scale;
        if self.is_left {
            x + margin..x + width
        } else {
            x..x + width - margin
        }
    }
}

#[derive(Clone, Default)]
pub struct TextLayout {
    pub text: String,
    pub content_widths: Option<ContentWidths>,
    pub layout: parley::layout::Layout<TextBrush>,
    pub(crate) boxes: Vec<InlineLayoutBox>,
    /// The edges of the inline elements in the layout that take up room, in text order.
    pub(crate) edges: Vec<InlineEdge>,
    /// Block-axis offset (in CSS px) of the line boxes from the top of the container's content
    /// box, as applied by `align-content`.
    pub block_offset: f32,
    /// The out-of-flow positions for which some inline span with an inline box below it is a
    /// containing block (as `SPAN_*_CB` flags). The inline root claims those boxes in its place.
    /// Set by each `RunMode::PerformLayout` run of inline layout.
    pub span_cb_flags: stylo_taffy::StyleFlags,
    /// Offset (in physical CSS px) of the unrounded content box origin from the rounded one in
    /// `final_layout`. Paint draws text from the unrounded origin so that it keeps its sub-pixel
    /// position while box edges stay snapped. Set by the `writing-mode` layout pass; zero otherwise.
    pub content_box_subpixel_offset: taffy::Point<f32>,
    /// Maps DOM offsets in the formatting context to byte offsets in `text`.
    pub offset_map: TextOffsetMap,
}

impl TextLayout {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn content_widths(&mut self) -> ContentWidths {
        *self
            .content_widths
            .get_or_insert_with(|| self.layout.calculate_content_widths())
    }

    /// Whether `byte_index` of `text` is the U+FFFC character that stands in for an in-flow
    /// inline box, or a character of an [`InlineEdge`]: characters that aren't text content.
    pub fn is_inline_box_char(&self, byte_index: usize) -> bool {
        let is_inline_box = self
            .text
            .get(byte_index..)
            .is_some_and(|rest| rest.starts_with(INLINE_BOX_CHAR))
            && self
                .boxes
                .iter()
                .any(|b| b.text_index == byte_index && b.kind == InlineLayoutBoxKind::Inline);
        is_inline_box || self.inline_edge_at(byte_index).is_some()
    }

    /// Whether the layout has any [`InlineEdge`]s.
    pub fn has_inline_edges(&self) -> bool {
        !self.edges.is_empty()
    }

    /// The inline edge whose inline box has id `box_id`, if it is an edge's box rather than an
    /// atomic inline's.
    pub fn inline_edge(&self, box_id: u64) -> Option<&InlineEdge> {
        InlineEdge::index(box_id).and_then(|index| self.edges.get(index))
    }

    /// The inline edge whose characters (its U+FFFC, mark and word joiner) include `byte_index`.
    pub fn inline_edge_at(&self, byte_index: usize) -> Option<&InlineEdge> {
        let index = self
            .edges
            .partition_point(|edge| edge.text_start + INLINE_EDGE_TEXT_LEN <= byte_index);
        self.edges
            .get(index)
            .filter(|edge| edge.text_start <= byte_index)
    }

    /// Records where the edges are in the text, once it is built.
    pub(crate) fn locate_inline_edges(&mut self) {
        if self.edges.is_empty() {
            return;
        }
        for inline_box in self.layout.inline_boxes() {
            if let Some(edge) = InlineEdge::index(inline_box.id).and_then(|i| self.edges.get_mut(i))
            {
                // The U+FFFC is the middle character of the edge's text
                edge.text_start = inline_box.index - INLINE_BOX_CHAR.len_utf8();
            }
        }
    }

    /// The byte index in `text` of the U+FFFC character that stands in for `node_id`, if it is
    /// an in-flow inline box of this layout.
    pub fn inline_box_char_index(&self, node_id: NodeId) -> Option<usize> {
        self.boxes
            .iter()
            .find(|b| b.node_id == node_id && b.kind == InlineLayoutBoxKind::Inline)
            .map(|b| b.text_index)
    }

    /// The byte index and node id of each box in document order.
    pub fn boxes_in_document_order(&self) -> impl Iterator<Item = (usize, NodeId)> + '_ {
        self.boxes.iter().map(|b| (b.text_index, b.node_id))
    }
}

pub use parley_web::INLINE_BOX_CHAR;

/// Maps DOM offsets in an inline formatting context to offsets in its layout text, and back.
pub type TextOffsetMap = parley_web::TextOffsetMap<NodeId>;

impl std::fmt::Debug for TextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TextLayout")
    }
}
