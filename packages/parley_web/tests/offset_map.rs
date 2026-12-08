//! White space collapsing, `text-transform` and the offset map, driven through Parley's
//! `StyleRunBuilder` the way a document engine would.

use parley::{
    FloatedBox, FontContext, InlineBox, Layout, LayoutContext, PositionedInlineBox,
    PositionedLayoutItem, TextStyle, TextWrapMode, WhiteSpaceCollapse,
};
use parley_web::{
    Affinity, CaseTransform, INLINE_EDGE_LINE_BREAKS, TextCase, TextOffsetMap, TextTransform,
    TextTransformer, WhiteSpace, WhiteSpaceCollapser, content_direction,
};

/// The computed styles of a text node that the collapser and transformer read.
#[derive(Clone, Copy)]
struct Style {
    collapse: WhiteSpaceCollapse,
    wrap: TextWrapMode,
    transform: TextTransform,
    lang: &'static str,
}

const NORMAL: Style = Style {
    collapse: WhiteSpaceCollapse::Collapse,
    wrap: TextWrapMode::Wrap,
    transform: TextTransform::NONE,
    lang: "",
};

const fn transformed(transform: TextTransform) -> Style {
    Style {
        transform,
        ..NORMAL
    }
}

const fn white_space(collapse: WhiteSpaceCollapse, wrap: TextWrapMode) -> Style {
    Style {
        collapse,
        wrap,
        ..NORMAL
    }
}

const fn case(case: TextCase) -> TextTransform {
    TextTransform {
        case,
        ..TextTransform::NONE
    }
}

const FULL_WIDTH: TextTransform = TextTransform {
    full_width: true,
    ..TextTransform::NONE
};

#[derive(Clone, Copy, PartialEq)]
enum BoxKind {
    InFlow,
    Floated,
}

/// An inline formatting context's content, in tree order. Node ids are `u32`s.
enum Item {
    Text(u32, &'static str, Style),
    InlineBox(u32, BoxKind),
    LineBreak(u32),
    /// The start (`true`) or end edge of an inline element with left-to-right content, as an
    /// inline box with an id and a width.
    Edge(u32, bool, f32),
}

struct Laid {
    text: String,
    layout: Layout<()>,
    map: TextOffsetMap<u32>,
}

impl Laid {
    /// The layout offset of every byte offset of text node `node`.
    fn layout_offsets(&self, node: u32, len: usize) -> Vec<usize> {
        (0..=len)
            .map(|source| self.map.layout_offset(node, source).unwrap())
            .collect()
    }
}

/// Builds `items` and breaks its lines at `width`.
fn lay_out(items: &[Item], width: Option<f32>) -> Laid {
    let mut font_cx = FontContext::new();
    let mut layout_cx = LayoutContext::new();
    let mut builder = layout_cx.style_run_builder(&mut font_cx, 1.0, true);
    let root_style = builder.push_style(
        TextStyle {
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            ..TextStyle::default()
        },
        None,
    );
    let mut collapser = WhiteSpaceCollapser::default();
    let mut transformer = TextTransformer::default();
    for item in items {
        match *item {
            Item::Text(node, source, style) => {
                let style_index = builder.push_style(
                    TextStyle {
                        white_space_collapse: style.collapse,
                        text_wrap_mode: style.wrap,
                        ..TextStyle::default()
                    },
                    Some(root_style),
                );
                let transform = CaseTransform::new(style.transform, style.collapse, style.lang);
                let (text, changes) = transformer.transform(
                    source,
                    &transform,
                    collapser.text(),
                    collapser.has_pending_whitespace(),
                );
                let white_space = WhiteSpace {
                    collapse: style.collapse,
                    collapsed_space: if style.transform.full_width {
                        "\u{3000}"
                    } else {
                        " "
                    },
                    wrap: style.wrap == TextWrapMode::Wrap,
                };
                collapser.push_text(
                    &mut builder,
                    style_index,
                    Some(root_style),
                    node,
                    source,
                    text,
                    changes,
                    white_space,
                );
            }
            Item::InlineBox(node, BoxKind::InFlow) => {
                collapser.push_inline_box(
                    &mut builder,
                    root_style,
                    node,
                    InlineBox {
                        id: node.into(),
                        index: 0,
                        width: 1.0,
                        height: 1.0,
                        baseline: None,
                        vertical_align: Default::default(),
                    },
                );
                transformer.word_break(collapser.text().len());
            }
            Item::InlineBox(node, BoxKind::Floated) => {
                let index = collapser.push_out_of_flow_box(node);
                builder.push_floated_box(FloatedBox {
                    id: node.into(),
                    index,
                });
            }
            Item::LineBreak(node) => {
                collapser.push_line_break(&mut builder, root_style, node);
                transformer.word_break(collapser.text().len());
            }
            Item::Edge(id, is_start, width) => {
                collapser.push_inline_edge(
                    &mut builder,
                    (root_style, root_style),
                    InlineBox {
                        id: id.into(),
                        index: 0,
                        width,
                        height: 0.0,
                        baseline: None,
                        vertical_align: Default::default(),
                    },
                    is_start,
                    false,
                );
            }
        }
    }
    if items.iter().any(|item| matches!(item, Item::Edge(..))) {
        builder.set_line_break_override(Some(INLINE_EDGE_LINE_BREAKS));
    }
    let (text, map) = collapser.finish(&mut builder);
    let mut layout = builder.build(&text);
    layout.break_all_lines(width);
    Laid { text, layout, map }
}

use Item::{Edge, InlineBox as Box, LineBreak, Text};

/// The positioned inline box with id `id`, and the index of its line.
fn positioned_box(layout: &Layout<()>, id: u64) -> (usize, PositionedInlineBox) {
    layout
        .lines()
        .enumerate()
        .find_map(|(line_index, line)| {
            line.items().find_map(|item| match item {
                PositionedLayoutItem::InlineBox(inline_box) if inline_box.id == id => {
                    Some((line_index, inline_box))
                }
                _ => None,
            })
        })
        .unwrap()
}

#[test]
fn collapsed_white_space_across_nodes() {
    // `  a  <b> b </b>  c  `
    let laid = lay_out(
        &[
            Text(1, "  a  ", NORMAL),
            Text(2, " b ", NORMAL),
            Text(3, "  c  ", NORMAL),
        ],
        None,
    );
    assert_eq!(laid.text, "a b c");
    // "  a  " -> "a ": the leading run is removed, the trailing one kept.
    assert_eq!(laid.layout_offsets(1, 5), [0, 0, 0, 1, 2, 2]);
    // " b " -> "b": the leading space collapses into the pending one before it.
    assert_eq!(laid.layout_offsets(2, 3), [2, 2, 3, 4]);
    assert_eq!(laid.layout_offsets(3, 5), [4, 4, 4, 5, 5, 5]);
    let map = &laid.map;
    assert_eq!(map.source_position(2, Affinity::Upstream), Some((1, 4)));
    assert_eq!(map.source_position(2, Affinity::Downstream), Some((2, 1)));
    assert_eq!(map.source_position(1, Affinity::Downstream), Some((1, 3)));
    assert_eq!(map.source_position(5, Affinity::Upstream), Some((3, 3)));
    assert_eq!(map.source_position(5, Affinity::Downstream), Some((3, 5)));
}

#[test]
fn text_transforms_that_change_length() {
    let laid = lay_out(
        &[Text(1, "aßb", transformed(case(TextCase::Uppercase)))],
        None,
    );
    assert_eq!(laid.text, "ASSB");
    // `ß` is two bytes in both texts, but one character becomes two.
    assert_eq!(laid.layout_offsets(1, 4), [0, 1, 3, 3, 4]);
    assert_eq!(
        laid.map.source_position(2, Affinity::Upstream),
        Some((1, 1))
    );
    assert_eq!(
        laid.map.source_position(2, Affinity::Downstream),
        Some((1, 3))
    );
}

#[test]
fn composed_text_transforms() {
    let uppercase_full_width = TextTransform {
        full_width: true,
        ..case(TextCase::Uppercase)
    };
    let laid = lay_out(&[Text(1, "aßb", transformed(uppercase_full_width))], None);
    assert_eq!(laid.text, "ＡＳＳＢ");
    assert_eq!(laid.layout_offsets(1, 4), [0, 3, 9, 9, 12]);
}

#[cfg(feature = "text-transform-icu")]
#[test]
fn language_sensitive_text_transforms() {
    // Greek uppercasing removes the accent and `ß` expands, so the character count is unchanged.
    let greek = Style {
        lang: "el",
        ..transformed(case(TextCase::Uppercase))
    };
    let laid = lay_out(&[Text(1, "α\u{301}ßb", greek)], None);
    assert_eq!(laid.text, "ΑSSB");
    assert_eq!(laid.layout_offsets(1, 7), [0, 1, 2, 2, 2, 4, 4, 5]);
}

#[test]
fn full_width_collapses_to_ideographic_space() {
    let laid = lay_out(&[Text(1, "a  b", transformed(FULL_WIDTH))], None);
    assert_eq!(laid.text, "ａ\u{3000}ｂ");
    assert_eq!(laid.layout_offsets(1, 4), [0, 3, 6, 6, 9]);
}

#[test]
fn breaks_and_inline_boxes() {
    // `a \n b<img> <float> c<br>d` under `white-space: pre-line`.
    let pre_line = white_space(WhiteSpaceCollapse::PreserveBreaks, TextWrapMode::Wrap);
    let laid = lay_out(
        &[
            Text(1, "a \n b", pre_line),
            Box(2, BoxKind::InFlow),
            Text(3, " ", pre_line),
            Box(4, BoxKind::Floated),
            Text(5, " c", pre_line),
            LineBreak(6),
            Text(7, "d", pre_line),
        ],
        None,
    );
    // Spaces around the preserved break are removed, and the float doesn't end the run.
    assert_eq!(laid.text, "a\nb\u{FFFC} c\nd");
    assert_eq!(laid.layout_offsets(1, 5), [0, 1, 1, 2, 2, 3]);
    // " c" -> "c": its space collapsed into the one before the float.
    assert_eq!(laid.layout_offsets(5, 2), [7, 7, 8]);
    assert_eq!(laid.map.layout_range(6), Some(8..9));
}

#[test]
fn out_of_flow_boxes_follow_pending_space() {
    // The map keeps document order, so the float comes after the space before it. Parley
    // anchors it before that space.
    let laid = lay_out(
        &[
            Text(1, "a ", NORMAL),
            Box(2, BoxKind::Floated),
            Text(3, "b", NORMAL),
        ],
        None,
    );
    assert_eq!(laid.text, "a b");
    assert_eq!(laid.map.layout_range(2), Some(2..2));
    let anchor = laid
        .layout
        .floated_boxes()
        .find(|floated_box| floated_box.id == 2)
        .unwrap()
        .index;
    assert_eq!(anchor, 1);
}

#[test]
fn inline_edges_are_transparent_to_white_space() {
    // `a <span> b </span> c`, the span with a start and an end edge: each collapsible run keeps
    // its first space, which is before the edge that the run goes across.
    let laid = lay_out(
        &[
            Text(1, "a ", NORMAL),
            Edge(10, true, 5.0),
            Text(2, " b ", NORMAL),
            Edge(11, false, 5.0),
            Text(3, " c", NORMAL),
        ],
        None,
    );
    // Each edge is a left-to-right mark (the direction of `b`), U+FFFC and a word joiner.
    assert_eq!(
        laid.text,
        "a \u{200E}\u{FFFC}\u{2060}b \u{2060}\u{FFFC}\u{200E}c"
    );
    let indices: Vec<_> = laid.layout.inline_boxes().map(|b| b.index).collect();
    assert_eq!(indices, [5, 16]);
    assert_eq!(laid.layout_offsets(1, 2), [0, 1, 2]);
    // The space of " b " collapsed into the one before the start edge.
    assert_eq!(laid.layout_offsets(2, 3), [11, 11, 12, 13]);
    assert_eq!(laid.layout_offsets(3, 2), [22, 22, 23]);
}

#[test]
fn white_space_at_line_ends_is_removed_inside_inline_edges() {
    // `<span> a </span>` alone: the edges aren't content, so both spaces are removed.
    let laid = lay_out(
        &[
            Edge(10, true, 5.0),
            Text(1, " a ", NORMAL),
            Edge(11, false, 5.0),
        ],
        None,
    );
    assert_eq!(
        laid.text,
        "\u{200E}\u{FFFC}\u{2060}a\u{2060}\u{FFFC}\u{200E}"
    );
    assert_eq!(laid.layout_offsets(1, 3), [9, 9, 10, 10]);
}

#[test]
fn inline_edges_stay_on_the_line_of_their_content() {
    let items = [
        Text(1, "aaaa ", NORMAL),
        Edge(10, true, 5.0),
        Text(2, "bbbb", NORMAL),
        Edge(11, false, 5.0),
    ];
    let unbroken = lay_out(&items, None);
    let (_, start) = positioned_box(&unbroken.layout, 10);
    let (_, end) = positioned_box(&unbroken.layout, 11);
    assert!(end.x > start.x + start.width, "{start:?} {end:?}");

    // The start edge would fit after "aaaa ", but "bbbb" wouldn't: the edge moves with it.
    let broken = lay_out(&items, Some(start.x + start.width + 1.0));
    let (start_line, _) = positioned_box(&broken.layout, 10);
    let (end_line, _) = positioned_box(&broken.layout, 11);
    assert_eq!((start_line, end_line), (1, 1));

    // The edges and the content between them can't be broken apart.
    let min_content = unbroken.layout.calculate_content_widths().min;
    assert!(
        min_content >= end.x + end.width - start.x - 0.01,
        "{min_content} {start:?} {end:?}"
    );
}

#[test]
fn content_direction_of_inline_elements() {
    let hebrew = "\u{5E9}\u{5DC}\u{5D5}\u{5DD}";
    assert_eq!(content_direction(["a", " b"]), Some(false));
    assert_eq!(content_direction([hebrew, " 1"]), Some(true));
    // No single direction: the element's own direction decides
    assert_eq!(content_direction(["abc ", hebrew]), None);
    assert_eq!(content_direction(["123", ""]), None);
    assert_eq!(content_direction(["a\nb"]), None);
}
