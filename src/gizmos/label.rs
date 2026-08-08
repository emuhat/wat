use crate::base::PropType;
use crate::base::Resources;
use crate::color::{roles, WatColor};
use crate::helpers::marquee::{marquee_offset, MarqueeConfig};
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::Color;
use skia_safe::Paint;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

// #[derive(Debug)]
pub struct LabelGizmo {
    pub text: Option<String>,
    pub text_color: WatColor,
    // pub font_size: f32,
    pub font_index: Option<usize>,
    halign: f32,
    valign: f32,
    wrap: bool,
    marquee: bool,
    marquee_start: Option<Instant>,
    last_text_for_marquee: Option<String>,
    /// Word-wrapped line breaks for the current (text, width). Wrapping walks
    /// the string measuring candidate lines, so it's cached and only redone
    /// when the text or the available width actually changes.
    wrap_cache: Option<WrapCache>,
    /// When this label was last *rendered* while its marquee was overflowing,
    /// i.e. actually scrolling.
    ///
    /// Whether the text overflows depends on its measured width, which isn't
    /// known until render time — hence recording it there. It's a timestamp
    /// rather than a flag because a label can stop being rendered without ever
    /// getting the chance to clear one: switch away from a page holding a
    /// scrolling label and it would claim to be animating forever, which would
    /// keep the host redrawing forever. Going stale fixes that by itself.
    marquee_scrolling_at: Option<Instant>,
}

/// How long after its last scrolling render a marquee label keeps asking for
/// frames. Only needs to outlast one frame interval; the rest is slack.
const MARQUEE_ANIMATING_TTL: std::time::Duration = std::time::Duration::from_millis(100);

struct WrapCache {
    text: String,
    width: f32,
    lines: Vec<String>,
}

impl LabelGizmo {
    pub fn render(
        &mut self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        nodevec[myid].render_bg(canvas, &resources);

        // draw the text
        if let Some(text) = &self.text {
            if let Some(font_index) = self.font_index {
                let rect = &nodevec[myid].rect;
                let font = resources.get_font_from_index(font_index);
                let mut paint = Paint::default();
                paint.set_color(self.text_color.resolve(&resources));

                let metrics = font.metrics().1;
                let ascent = metrics.ascent; // negative
                let line_height = metrics.descent - metrics.ascent;

                canvas.save();
                canvas.clip_rect(rect, skia_safe::ClipOp::Intersect, true);

                if self.wrap {
                    self.marquee_scrolling_at = None;
                    // Inlined rather than a `&mut self` helper so the borrow
                    // checker can see that only `wrap_cache` is written while
                    // `text` still borrows `self.text`.
                    let avail = rect.width();
                    let stale = match &self.wrap_cache {
                        Some(c) => c.text != *text || c.width != avail,
                        None => true,
                    };
                    if stale {
                        self.wrap_cache = Some(WrapCache {
                            text: text.clone(),
                            width: avail,
                            lines: word_wrap(text, font, avail, resources),
                        });
                    }
                    let lines = &self.wrap_cache.as_ref().unwrap().lines;
                    let content_h = lines.len() as f32 * line_height;
                    let y0 = rect.top() - ascent + (rect.height() - content_h) * self.valign;
                    for (i, line) in lines.iter().enumerate() {
                        let shaped = resources.shape_text(font, line);
                        let x = rect.left() + (rect.width() - shaped.width) * self.halign;
                        if let Some(blob) = &shaped.blob {
                            canvas.draw_text_blob(
                                blob,
                                (x, y0 + i as f32 * line_height),
                                &paint,
                            );
                        }
                    }
                } else {
                    let content_h = line_height;
                    let baseline_y = rect.top() - ascent + (rect.height() - content_h) * self.valign;
                    let shaped = resources.shape_text(font, text);
                    let bounds = shaped.bounds;
                    let overflowing = self.marquee && bounds.width() > rect.width();
                    self.marquee_scrolling_at = overflowing.then(Instant::now);
                    let xoff = if overflowing {
                        if self.last_text_for_marquee.as_deref() != Some(text.as_str()) {
                            self.last_text_for_marquee = Some(text.clone());
                            self.marquee_start = Some(Instant::now());
                        }
                        let start = self.marquee_start.get_or_insert_with(Instant::now);
                        let elapsed = start.elapsed().as_secs_f32();
                        marquee_offset(
                            bounds.width(),
                            rect.width(),
                            elapsed,
                            &MarqueeConfig::default(),
                        )
                    } else {
                        (rect.width() - bounds.width()) * self.halign
                    };
                    if let Some(blob) = &shaped.blob {
                        canvas.draw_text_blob(
                            blob,
                            (rect.left() + xoff, baseline_y),
                            &paint,
                        );
                    }
                }

                canvas.restore();
            }
        }
    }

    fn new_empty() -> Self {
        Self {
            text: None,
            text_color: WatColor::from(Color::BLACK),
            font_index: None,
            halign: 0.0,
            valign: 0.0,
            wrap: false,
            marquee: false,
            marquee_start: None,
            last_text_for_marquee: None,
            wrap_cache: None,
            marquee_scrolling_at: None,
        }
    }

    /// A marquee label mid-scroll redraws every frame; everything else about a
    /// label changes only when its text or color is written.
    pub fn is_animating(&self) -> bool {
        match self.marquee_scrolling_at {
            Some(t) => t.elapsed() < MARQUEE_ANIMATING_TTL,
            None => false,
        }
    }

    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        self.text = parse_helpers::get_string_prop(props, "text");
        self.text_color = parse_helpers::get_color_prop(props, "text_color", resources)
            .unwrap_or_else(|| WatColor::themed(roles::INK, Color::BLACK, resources));
        self.font_index = resources.index_from_font_key(parse_helpers::get_string_prop(props, "font"));
        self.halign = parse_helpers::get_f32_prop(props, "halign").unwrap_or(0.0);
        self.valign = parse_helpers::get_f32_prop(props, "valign").unwrap_or(0.0);
        self.wrap = parse_helpers::get_bool_prop(props, "wrap").unwrap_or(false);
        self.marquee = parse_helpers::get_bool_prop(props, "marquee").unwrap_or(false);
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<LabelGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}

/// Measures through the shared text cache rather than `Font::measure_str`: the
/// cache is what applies the fallback chain, and a direct measure would size
/// non-Latin text by its tofu-box advance and wrap in the wrong place.
fn word_wrap(
    text: &str,
    font: &skia_safe::Font,
    max_width: f32,
    resources: &Resources,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{} {}", current, word)
        };
        let w = resources.shape_text(font, &candidate).width;
        if w <= max_width || current.is_empty() {
            current = candidate;
        } else {
            lines.push(current);
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}
