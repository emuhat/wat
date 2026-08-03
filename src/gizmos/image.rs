use crate::base::PropType;
use crate::base::Resources;
use crate::color::{roles, WatColor};
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::PaintStyle;
use skia_safe::{ClipOp, RRect, Rect};
use skia_safe::{Color, Paint};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use tokio::sync::oneshot;

use skia_safe::{
    AlphaType, ColorType, Data, FilterMode, Image, ImageInfo, MipmapMode, SamplingOptions,
};

/// Gaussian sigma for the album-art drop shadow.
const SHADOW_SIGMA: f32 = 10.0;

/// How much larger than its on-screen rect we keep the decoded image, so it
/// stays crisp on hi-dpi displays (the canvas is scaled by the device pixel
/// ratio at draw time). Capped to bound memory; the final fit to the rect
/// happens at render with mipmapped sampling.
pub const SOURCE_OVERSAMPLE: f32 = 3.0;

pub async fn load_and_scale_image(
    source: String,
    target_width: f32,
    target_height: f32,
) -> Option<Image> {
    let raw_data = std::fs::read(Path::new(&source)).ok()?;
    decode_and_scale(&raw_data, target_width, target_height)
}

pub fn decode_and_scale(
    raw_data: &[u8],
    target_width: f32,
    target_height: f32,
) -> Option<Image> {
    // Decode with the `image` crate so we handle any format it supports
    // (png, jpeg, webp, gif, ...) without needing skia codec features.
    let decoded = match image::load_from_memory(raw_data) {
        Ok(i) => i.to_rgba8(),
        Err(e) => {
            println!("decode_and_scale: image decode failed: {e}");
            return None;
        }
    };
    let (w, h) = decoded.dimensions();

    // Downscale (high quality, Lanczos3) to a cap a few times the on-screen
    // size; never upscale a smaller source. We deliberately keep it larger
    // than the rect so render-time sampling has detail to work with on hi-dpi.
    let cap = ((target_width.max(target_height) * SOURCE_OVERSAMPLE).ceil() as u32).max(1);
    let scaled = if w.max(h) > cap {
        let (nw, nh) = if w >= h {
            (cap, (cap as f32 * h as f32 / w as f32).round().max(1.0) as u32)
        } else {
            ((cap as f32 * w as f32 / h as f32).round().max(1.0) as u32, cap)
        };
        image::imageops::resize(&decoded, nw, nh, image::imageops::FilterType::Lanczos3)
    } else {
        decoded
    };

    let (w, h) = scaled.dimensions();
    let pixels = scaled.into_raw();
    let info = ImageInfo::new(
        (w as i32, h as i32),
        ColorType::RGBA8888,
        AlphaType::Unpremul,
        None,
    );
    let data = Data::new_copy(&pixels);
    skia_safe::images::raster_from_data(&info, data, (w * 4) as usize)
}

pub struct ImageGizmo {
    image_receiver: Option<oneshot::Receiver<Image>>,
    image: Option<skia_safe::Image>,
    shadow_color: WatColor,
    empty_stroke_color: WatColor,
    /// Composited over the artwork; alpha carries the strength.
    wash_color: WatColor,
    target_width: f32,
    target_height: f32,
    corner_radius: f32,
}

impl ImageGizmo {
    pub fn render(
        &self,
        nodevec: &Vec<WatNode>,
        myid: usize,
        canvas: &skia_safe::canvas::Canvas,
        resources: &Resources,
    ) {
        // nodevec[myid].render_bg(canvas, &resources);

        let rect = &nodevec[myid].rect;

        let rrect = RRect::new_rect_xy(rect, self.corner_radius, self.corner_radius);

        if let Some(image) = &self.image {
            // The decoded image is kept larger than the rect; scale it down to
            // the rect here so the draw happens at the canvas's device
            // resolution (crisp on hi-dpi). Mipmapped sampling keeps the
            // downscale alias-free.
            let dst = Rect::from_xywh(rect.left(), rect.top(), rect.width(), rect.height());
            let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear);

            // Silhouette drop shadow: render *only* the shadow, shaped by the
            // image's own alpha. For an opaque cover this is the whole tile (a
            // soft halo, as before); for a semi-transparent PNG the shadow
            // follows the artwork instead of putting a rectangle behind it.
            // Offset 0 keeps the symmetric-halo look; the blur does the rest.
            let mut shadow_paint = Paint::default();
            shadow_paint.set_anti_alias(true);
            if let Some(shadow) = skia_safe::image_filters::drop_shadow_only(
                (0.0, 0.0),
                (SHADOW_SIGMA, SHADOW_SIGMA),
                self.shadow_color.resolve(&resources),
                None,
                None,
                skia_safe::image_filters::CropRect::NO_CROP_RECT,
            ) {
                shadow_paint.set_image_filter(shadow);
                canvas.draw_image_rect_with_sampling_options(
                    image, None, dst, sampling, &shadow_paint,
                );
            }

            // Actual artwork, clipped to the rounded rect.
            let mut img_paint = Paint::default();
            img_paint.set_anti_alias(true);

            // Cover treatment: see `wat::color::wash_matrix`. A colour filter
            // rather than a fill over the top, so a cover with transparency
            // keeps it instead of gaining a wash-coloured tile.
            if let Some(m) = crate::color::wash_matrix(self.wash_color.resolve(&resources)) {
                img_paint.set_color_filter(skia_safe::color_filters::matrix_row_major(&m, None));
            }
            canvas.save();
            canvas.clip_rrect(rrect, ClipOp::Intersect, true);
            canvas.draw_image_rect_with_sampling_options(image, None, dst, sampling, &img_paint);

            canvas.restore();
        } else {
            // Outline (stroke) on top
            let mut stroke_paint = Paint::default();
            stroke_paint.set_color(self.empty_stroke_color.resolve(&resources));
            stroke_paint.set_anti_alias(true);
            stroke_paint.set_style(PaintStyle::Stroke);
            stroke_paint.set_stroke_width(2.0);
            canvas.draw_rrect(rrect, &stroke_paint);
        }
    }

    /// An in-flight load owes a frame: `update` polls the channel, and the
    /// image appears only on a frame that runs after it resolves.
    pub fn is_animating(&self) -> bool {
        self.image_receiver.is_some()
    }

    pub fn update(&mut self, _nodevec: &Vec<WatNode>, _myid: usize) {
        if let Some(rx) = &mut self.image_receiver {
            match rx.try_recv() {
                Ok(image) => {
                    self.image = Some(image);
                    self.image_receiver = None;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    // Still waiting
                }
                Err(_) => {
                    // Channel closed or error — drop it
                    self.image_receiver = None;
                }
            }
        }
    }
}

impl ImageGizmo {
    pub fn load_image(&mut self, image_path: String) {
        println!("Start Image Load {}", image_path);

        let (tx, rx) = oneshot::channel();
        self.image_receiver = Some(rx);

        let width_clone = self.target_width;
        let height_clone = self.target_height;
        tokio::spawn(async move {
            if let Some(image) = load_and_scale_image(image_path, width_clone, height_clone).await {
                let _ = tx.send(image);
            }
        });
    }

    pub fn load_image_bytes(&mut self, bytes: Vec<u8>) {
        let (tx, rx) = oneshot::channel();
        self.image_receiver = Some(rx);

        let width_clone = self.target_width;
        let height_clone = self.target_height;
        tokio::spawn(async move {
            if let Some(image) = decode_and_scale(&bytes, width_clone, height_clone) {
                let _ = tx.send(image);
            }
        });
    }

    pub fn target_size(&self) -> (f32, f32) {
        (self.target_width, self.target_height)
    }

    pub fn nuke_image(&mut self) {
        self.image_receiver = None;
        self.image = None;
    }

    fn new_empty() -> Self {
        Self {
            image: None,
            image_receiver: None,
            target_width: 128.0,
            target_height: 128.0,
            shadow_color: WatColor::from(Color::from_argb(128, 0, 0, 0)),
            empty_stroke_color: WatColor::from(Color::from_argb(128, 0, 0, 0)),
            wash_color: WatColor::from(Color::from_argb(0, 0, 0, 0)),
            corner_radius: 15.0,
        }
    }

    /// Apply immutable prop fields. Preserves `image` and `image_receiver`
    /// so in-flight loads survive reconciliation.
    pub fn apply_props(
        &mut self,
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) {
        if let Some(rect) = parse_helpers::get_rect_prop(props) {
            self.target_width = rect.width();
            self.target_height = rect.height();
        } else {
            self.target_width = 128.0;
            self.target_height = 128.0;
        }
        self.shadow_color = parse_helpers::get_color_prop(props, "shadow_color", resources)
            .unwrap_or_else(|| {
                WatColor::themed(roles::SHADOW, Color::from_argb(128, 0, 0, 0), resources)
            });
        // The placeholder outline shown before an image loads: secondary ink,
        // since it is chrome rather than content.
        self.empty_stroke_color =
            parse_helpers::get_color_prop(props, "empty_stroke_color", resources)
                .unwrap_or_else(|| {
                    WatColor::themed(roles::DIM, Color::from_argb(128, 0, 0, 0), resources)
                });
        // Defaults to the palette's `cover_wash`, transparent where a palette
        // does not name one — so a light theme is untouched and a dark theme
        // dims its artwork without either being wired up per image.
        self.wash_color = parse_helpers::get_color_prop(props, "wash_color", resources)
            .unwrap_or_else(|| {
                WatColor::themed(roles::COVER_WASH, Color::from_argb(0, 0, 0, 0), resources)
            });
        self.corner_radius = parse_helpers::get_f32_prop(props, "corner_radius").unwrap_or(15.0);
    }

    pub fn from_parsed(
        props: &HashMap<String, PropType>,
        resources: &Resources,
    ) -> Rc<RefCell<ImageGizmo>> {
        let mut g = Self::new_empty();
        g.apply_props(props, resources);
        Rc::new(RefCell::new(g))
    }
}
