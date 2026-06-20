use usvg::TreeParsing;
// Use resvg's re-exported tiny-skia to avoid version conflicts
use resvg::tiny_skia;
use resvg::usvg;
use resvg::Tree as ResvgTree; // Also use resvg's re-exported usvg
use skia_safe::AlphaType;
use skia_safe::Canvas;
use skia_safe::Color;
use skia_safe::ColorType;
use skia_safe::Data;
use skia_safe::Image;
use skia_safe::ImageInfo;
use skia_safe::Paint;
use skia_safe::image_filters;

pub struct LoadedSvg {
    image: Image, // Final pre-rendered Skia image
    pub width: f32,
    pub height: f32,
}

impl LoadedSvg {
    pub fn from_data(
        svg_data: &[u8],
        target_width: u32,
        target_height: u32,
        scalar: f32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let options = usvg::Options::default();
        let usvg_tree = usvg::Tree::from_data(svg_data, &options)?;
        let resvg_tree = ResvgTree::from_usvg(&usvg_tree);

        // Render to full target size
        let mut pixmap =
            tiny_skia::Pixmap::new(target_width, target_height).ok_or("Failed to create pixmap")?;

        let svg_size = resvg_tree.size;
        let scale_x = target_width as f32 / svg_size.width();
        let scale_y = target_height as f32 / svg_size.height();
        let scale = scale_x.min(scale_y) * scalar; // Maintain aspect ratio

        // Calculate translation to center the scaled image
        let scaled_width = svg_size.width() * scale;
        let scaled_height = svg_size.height() * scale;

        let transform = tiny_skia::Transform::from_translate(0.0, 0.0).post_scale(scale, scale);

        resvg_tree.render(transform, &mut pixmap.as_mut());

        // Convert pixmap to skia_safe::Image
        let image_info = ImageInfo::new(
            (target_width as i32, target_height as i32),
            ColorType::RGBA8888,
            AlphaType::Premul,
            None,
        );

        let image = skia_safe::images::raster_from_data(
            &image_info,
            Data::new_copy(pixmap.data()),
            (target_width * 4) as usize,
        )
        .ok_or("Failed to create Skia image")?;

        Ok(Self {
            image,
            width: scaled_width as f32,
            height: scaled_height as f32,
        })
    }

    /// Load an SVG from a file path
    pub fn from_file(
        path: &str,
        target_width: u32,
        target_height: u32,
        scalar: f32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let svg_data = std::fs::read(path)?;
        Self::from_data(&svg_data, target_width, target_height, scalar)
    }

    pub fn draw_with_tint(&self, canvas: &Canvas, x: f32, y: f32, paint: Option<&Paint>) {
        canvas.save();
        canvas.translate((x, y));
        canvas.draw_image(&self.image, (0, 0), paint);
        canvas.restore();
    }

    /// Like `draw_with_tint` but adds a drop-shadow glow behind the image.
    /// `paint` may carry a color filter (e.g. SrcIn tint); the glow image
    /// filter is layered on top of whatever is already in it.
    pub fn draw_with_glow(
        &self,
        canvas: &Canvas,
        x: f32,
        y: f32,
        glow_color: Color,
        sigma: f32,
        paint: Option<&Paint>,
    ) {
        let mut p = paint.cloned().unwrap_or_default();
        if let Some(filter) =
            image_filters::drop_shadow((0.0, 0.0), (sigma, sigma), glow_color, None, None, None)
        {
            p.set_image_filter(filter);
        }
        canvas.save();
        canvas.translate((x, y));
        canvas.draw_image(&self.image, (0, 0), Some(&p));
        canvas.restore();
    }
}
