#![warn(missing_docs)]

//! CSS text processing for Parley's [`StyleRunBuilder`](parley::StyleRunBuilder): `text-transform`,
//! white space collapsing, and a map between offsets in the source text nodes and offsets in
//! the laid out text.
//!
//! For each inline formatting context, push its text nodes in order:
//!
//! 1. [`TextTransformer::transform`] applies a [`CaseTransform`] to a text node's content and
//!    reports where the output's length differs from its source as [`TextChange`]s.
//! 2. [`WhiteSpaceCollapser::push_text`] collapses the transformed text's white space, pushes
//!    style runs to the `StyleRunBuilder` and records where each part of the source ended up.
//!    Inline boxes, the edges of inline elements, `<br>`s and generated text (e.g. list markers)
//!    have their own `push_*` methods.
//! 3. [`WhiteSpaceCollapser::finish`] returns the collapsed text (to pass to
//!    [`StyleRunBuilder::build_into`](parley::StyleRunBuilder::build_into)) and the
//!    [`TextOffsetMap`], which maps source offsets to layout offsets and back.
//!
//! Text nodes are identified by a generic `Id`, so this works with any document tree. The
//! text transforms and white space handling are CSS values, which callers convert from their
//! own style system.

mod collapse;
mod offset_map;
mod text_transform;

pub use collapse::{
    INLINE_EDGE_LINE_BREAKS, TextChange, WhiteSpace, WhiteSpaceCollapser, content_direction,
};
pub use offset_map::{Affinity, TextOffsetMap};
pub use text_transform::{
    CaseTransform, TextCase, TextTransform, TextTransformer, full_size_kana, full_width,
};

/// The character Parley places in the text for each in-flow inline box.
pub const INLINE_BOX_CHAR: char = '\u{FFFC}';

/// U+2060 WORD JOINER, which glues the inline box of an inline element's edge to the element's
/// content (see [`WhiteSpaceCollapser::push_inline_edge`]).
pub const WORD_JOINER: char = '\u{2060}';

/// The length in bytes of the text of an inline element's edge: a directional mark, its
/// [`INLINE_BOX_CHAR`] and a [`WORD_JOINER`], in that order for a start edge and in the reverse
/// order for an end edge. Each of the three characters is three bytes long.
pub const INLINE_EDGE_TEXT_LEN: usize = 3 * INLINE_BOX_CHAR.len_utf8();
