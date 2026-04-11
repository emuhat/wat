use crate::base::PropType;
use crate::base::Resources;
use crate::color::WatColor;
use crate::node::WatNode;
use crate::parse_helpers;
use skia_safe::CubicResampler;
use skia_safe::PaintStyle;
use skia_safe::Point;
use skia_safe::{ClipOp, RRect};
use skia_safe::{Color, MaskFilter, Paint};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use tokio::sync::oneshot;

use skia_safe::{AlphaType, ColorType, Data, Image, ImageInfo, SamplingOptions};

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
    let pixels = decoded.into_raw();

    let src_info = ImageInfo::new(
        (w as i32, h as i32),
        ColorType::RGBA8888,
        AlphaType::Unpremul,
        None,
    );
    let skia_data = Data::new_copy(&pixels);
    let image =
        skia_safe::images::raster_from_data(&src_info, skia_data, (w * 4) as usize)?;

    let target_info = ImageInfo::new(
        (target_width as i32, target_height as i32),
        ColorType::RGBA8888,
        AlphaType::Premul,
        None,
    );

    image.make_scaled(
        &target_info,
        SamplingOptions::from(CubicResampler::mitchell()),
    )
}

pub struct ImageGizmo {
    image_receiver: Option<oneshot::Receiver<Image>>,
    image: Option<skia_safe::Image>,
    shadow_color: WatColor,
    empty_stroke_color: WatColor,
    target_width: f32,
    target_height: f32,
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

        // rounded version
        let corner_radius_x = 15.0;
        let corner_radius_y = 15.0;
        let rrect = RRect::new_rect_xy(rect, corner_radius_x, corner_radius_y);

        if let Some(image) = &self.image {
            // non-rounded version
            // canvas.draw_image(image, Point::new(rect.left(), rect.top()), None);

            // Draw the drop shadow
            let mut shadow_paint = Paint::default();
            shadow_paint.set_color(self.shadow_color.resolve(&resources));
            shadow_paint.set_anti_alias(true);
            shadow_paint.set_mask_filter(MaskFilter::blur(
                skia_safe::BlurStyle::Normal,
                10.0,
                None,
            ));
            canvas.draw_rrect(rrect, &shadow_paint);

            canvas.save();
            canvas.clip_rrect(rrect, ClipOp::Intersect, true);
            canvas.draw_image(image, Point::new(rect.left(), rect.top()), None);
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
            .unwrap_or_else(|| WatColor::from(Color::from_argb(128, 0, 0, 0)));
        self.empty_stroke_color =
            parse_helpers::get_color_prop(props, "empty_stroke_color", resources)
                .unwrap_or_else(|| WatColor::from(Color::from_argb(128, 0, 0, 0)));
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
