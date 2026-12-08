//! The inline-axis margin, border and padding of non-atomic inline elements (`<a>`, `<span>`)
//! take up room in the line: the start edge before the element's first fragment and the end
//! edge after its last one, mirrored in right-to-left text. Fragment rects include the border
//! and padding but not the margin, and the edges don't show up in copied text.

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, BoundingRect, DocumentConfig};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use std::sync::Arc;

const WIDTH: u32 = 400;
const HEIGHT: u32 = 200;

fn make_doc(body: &str) -> HtmlDocument {
    let html = format!(
        "<!DOCTYPE html><html><head><style>\
         body {{ margin: 0; font: 20px/30px monospace }} p {{ margin: 0 }}\
         </style></head><body>{body}</body></html>"
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(WIDTH, HEIGHT, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    doc
}

fn rect(doc: &BaseDocument, selector: &str) -> BoundingRect {
    let node_id = doc.query_selector(selector).unwrap().unwrap();
    doc.get_client_bounding_rect(node_id).unwrap()
}

fn rects(doc: &BaseDocument, selector: &str) -> Vec<BoundingRect> {
    let node_id = doc.query_selector(selector).unwrap().unwrap();
    doc.node_client_rects(node_id)
}

#[track_caller]
fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 0.05,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn margins_separate_sibling_links() {
    let doc = make_doc(
        "<style>nav a { margin-left: 24px }</style>\
         <nav><a id=a>Swarms</a><a id=b>Pricing</a><a id=c>Docs</a></nav>",
    );
    let (a, b, c) = (rect(&doc, "#a"), rect(&doc, "#b"), rect(&doc, "#c"));
    // The margin is outside each link's rect, between it and the content before it
    assert_close(a.x, 24.0);
    assert_close(b.x, a.x + a.width + 24.0);
    assert_close(c.x, b.x + b.width + 24.0);
}

#[test]
fn padding_widens_the_bounding_rect() {
    let doc = make_doc(
        "<p><span id=plain>Pricing</span></p>\
         <p><span id=padded style='margin: 0 5px; padding: 0 10px; border: 2px solid'>Pricing</span>\
         <span id=after>x</span></p>",
    );
    let plain = rect(&doc, "#plain");
    let padded = rect(&doc, "#padded");
    let after = rect(&doc, "#after");
    // The rect includes the border and padding, but not the margin
    assert_close(padded.x, plain.x + 5.0);
    assert_close(padded.width, plain.width + 24.0);
    assert_close(after.x, padded.x + padded.width + 5.0);
}

#[test]
fn edges_are_mirrored_in_right_to_left_text() {
    // "שלום" in a right-to-left paragraph, where the start edge is on the right
    let doc = make_doc(
        "<p id=rtl dir=rtl style='width: 300px'>\
         <span id=plain>\u{5E9}\u{5DC}\u{5D5}\u{5DD}</span></p>\
         <p dir=rtl style='width: 300px'>\
         <span id=r style='margin-right: 9px; padding-left: 5px'>\u{5E9}\u{5DC}\u{5D5}\u{5DD}</span></p>",
    );
    let (rtl, plain, r) = (rect(&doc, "#rtl"), rect(&doc, "#plain"), rect(&doc, "#r"));
    // The margin of the start edge is outside the rect, the padding of the end edge inside it
    assert_close(r.x + r.width, rtl.x + rtl.width - 9.0);
    assert_close(r.width, plain.width + 5.0);
}

#[test]
fn edges_stay_around_left_to_right_content_in_right_to_left_text() {
    // Latin links in a right-to-left paragraph run left to right, each between its edges
    let doc = make_doc(
        "<p dir=rtl style='width: 300px'><span id=plain>ab</span></p>\
         <p id=p dir=rtl style='width: 300px'>\
         <a id=a style='padding: 0 3px 0 7px'>ab</a><a id=b>cd</a></p>",
    );
    let (p, plain) = (rect(&doc, "#p"), rect(&doc, "#plain"));
    let (a, b) = (rect(&doc, "#a"), rect(&doc, "#b"));
    assert_close(a.width, plain.width + 10.0);
    assert_close(b.x, a.x + a.width);
    assert_close(b.x + b.width, p.x + p.width);
}

#[test]
fn wrapped_span_has_its_start_edge_first_and_its_end_edge_last() {
    // One word per line, with and without padding
    let words = "aaaa bbbb cccc dddd";
    let doc = make_doc(&format!(
        "<p style='width: 80px'><span id=plain>{words}</span></p>\
         <p style='width: 80px'><span id=padded style='padding: 0 10px'>{words}</span></p>"
    ));
    let plain = rects(&doc, "#plain");
    let padded = rects(&doc, "#padded");
    assert_eq!(plain.len(), 4, "{plain:?}");
    assert_eq!(padded.len(), 4, "{padded:?}");

    let last = padded.len() - 1;
    for (line, (plain, padded)) in plain.iter().zip(&padded).enumerate() {
        let start_edge = if line == 0 { 10.0 } else { 0.0 };
        let end_edge = if line == last { 10.0 } else { 0.0 };
        assert_close(padded.x, plain.x);
        assert_close(padded.width, plain.width + start_edge + end_edge);
    }
}

#[test]
fn copied_text_has_no_edge_characters() {
    let mut doc = make_doc(
        "<p id=p>Read <a style='margin: 0 2px; padding: 0 4px'> the docs </a> <span \
         style='padding-left: 3px'></span>now</p>",
    );
    let p = doc.query_selector("#p").unwrap().unwrap();
    let len = {
        let layout = doc.get_node(p).unwrap().element_data().unwrap();
        let text = &layout.inline_layout_data.as_ref().unwrap().text;
        assert!(text.contains('\u{FFFC}'), "{text:?}");
        text.len()
    };
    doc.set_text_selection(p, 0, p, len);
    assert_eq!(
        doc.get_selected_text().as_deref(),
        Some("Read the docs now")
    );
}

#[test]
fn padding_hits_the_element_and_margin_its_parent() {
    let doc = make_doc(
        "<p><span id=outer>x<a id=link style='margin-left: 20px; padding-left: 20px'>Link</a>\
         </span></p>",
    );
    let outer = doc.query_selector("#outer").unwrap().unwrap();
    let link_id = doc.query_selector("#link").unwrap().unwrap();
    let link = rect(&doc, "#link");
    let y = (link.y + link.height / 2.0) as f32;
    let hit = |x: f64| doc.hit(x as f32, y).map(|hit| hit.node_id);

    assert_eq!(hit(link.x + 10.0), Some(link_id), "padding");
    assert_eq!(hit(link.x + 30.0), Some(link_id), "text");
    assert_eq!(hit(link.x - 10.0), Some(outer), "margin");
}

#[test]
fn background_covers_the_padding() {
    let mut doc = make_doc(
        "<p><span id=s style='margin-left: 10px; padding: 0 10px; background: #ff0000'>ab</span>\
         </p>",
    );
    let span = rect(&doc, "#s");
    let y = (span.y + span.height / 2.0) as usize;
    let buffer = render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| paint_scene(scene, &mut doc, 1.0, WIDTH, HEIGHT, 0, 0),
        WIDTH,
        HEIGHT,
    );
    let pixel = |x: f64| {
        let index = (y * WIDTH as usize + x as usize) * 4;
        [buffer[index], buffer[index + 1], buffer[index + 2]]
    };
    assert_eq!(pixel(span.x + 5.0), [255, 0, 0], "start padding");
    assert_eq!(pixel(span.x + span.width - 5.0), [255, 0, 0], "end padding");
    assert_ne!(pixel(span.x - 5.0), [255, 0, 0], "margin");
}
