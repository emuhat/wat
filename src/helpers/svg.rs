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
use skia_safe::FilterMode;
use skia_safe::Image;
use skia_safe::ImageInfo;
use skia_safe::MipmapMode;
use skia_safe::Paint;
use skia_safe::Rect;
use skia_safe::SamplingOptions;
use skia_safe::image_filters;
use std::sync::atomic::{AtomicU32, Ordering};

/// Device-pixel scale (a.k.a. DPI / HiDPI factor) that the render canvas is
/// scaled by. SVGs are rasterized once at construction time, so to stay sharp
/// under a `canvas.scale(dpi, dpi)` they must be rasterized at `logical * dpi`
/// physical pixels. Stored as f32 bits; defaults to 1.0 (`0x3F80_0000`), which
/// is correct for the unscaled Pi framebuffer path.
static RENDER_SCALE_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000);

/// Set the device-pixel scale used when rasterizing SVGs. Call once at startup,
/// before any `LoadedSvg` is constructed, with the window's scale factor (e.g.
/// 2.0 on a Retina display). Changing it later won't re-rasterize existing
/// icons or invalidate the `SvgCache`.
pub fn set_render_scale(scale: f32) {
    RENDER_SCALE_BITS.store(scale.max(0.1).to_bits(), Ordering::Relaxed);
}

/// The current device-pixel scale (defaults to 1.0).
pub fn render_scale() -> f32 {
    f32::from_bits(RENDER_SCALE_BITS.load(Ordering::Relaxed))
}

pub struct LoadedSvg {
    image: Image, // Final pre-rendered Skia image, at physical (device) resolution
    /// Logical (unscaled) content size — what layout/positioning uses.
    pub width: f32,
    pub height: f32,
    /// Logical footprint of the full raster (including any transparent padding),
    /// i.e. the destination rect size to draw the image at 1:1 device pixels.
    draw_width: f32,
    draw_height: f32,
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

        // `target_width`/`target_height` are *logical* sizes. Rasterize the
        // pixmap at physical (device) resolution so the icon stays sharp when
        // the canvas is later scaled by `dpi` — otherwise Skia upscales a
        // low-res raster and the edges alias.
        let dpi = render_scale();
        let phys_width = ((target_width as f32 * dpi).round() as u32).max(1);
        let phys_height = ((target_height as f32 * dpi).round() as u32).max(1);

        let mut pixmap =
            tiny_skia::Pixmap::new(phys_width, phys_height).ok_or("Failed to create pixmap")?;

        let svg_size = resvg_tree.size;
        let scale_x = target_width as f32 / svg_size.width();
        let scale_y = target_height as f32 / svg_size.height();
        // Logical fit scale (maintains aspect ratio), then the physical scale
        // that actually drives rasterization.
        let logical_scale = scale_x.min(scale_y) * scalar;
        let phys_scale = logical_scale * dpi;

        // Logical content size — unchanged from before; layout positions by this.
        let scaled_width = svg_size.width() * logical_scale;
        let scaled_height = svg_size.height() * logical_scale;

        let transform = tiny_skia::Transform::from_scale(phys_scale, phys_scale);

        resvg_tree.render(transform, &mut pixmap.as_mut());

        // Convert pixmap to skia_safe::Image (physical resolution)
        let image_info = ImageInfo::new(
            (phys_width as i32, phys_height as i32),
            ColorType::RGBA8888,
            AlphaType::Premul,
            None,
        );

        let image = skia_safe::images::raster_from_data(
            &image_info,
            Data::new_copy(pixmap.data()),
            (phys_width * 4) as usize,
        )
        .ok_or("Failed to create Skia image")?;

        Ok(Self {
            image,
            width: scaled_width,
            height: scaled_height,
            // Logical footprint of the full raster == the target box in logical
            // units (phys / dpi), used as the draw destination rect.
            draw_width: phys_width as f32 / dpi,
            draw_height: phys_height as f32 / dpi,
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
        // The raster is at device resolution; draw it into a *logical*-sized
        // destination rect with linear sampling so the canvas's dpi scale maps
        // it ~1:1 to device pixels (sharp) instead of nearest-upscaling it.
        let dst = Rect::from_xywh(x, y, self.draw_width, self.draw_height);
        let default_paint;
        let paint = match paint {
            Some(p) => p,
            None => {
                default_paint = Paint::default();
                &default_paint
            }
        };
        canvas.draw_image_rect_with_sampling_options(
            &self.image,
            None,
            dst,
            SamplingOptions::new(FilterMode::Linear, MipmapMode::None),
            paint,
        );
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
        self.draw_with_shadow(canvas, x, y, glow_color, (0.0, 0.0), sigma, paint)
    }

    /// Blurred silhouette of the artwork behind it, shaped by the SVG's own
    /// alpha rather than by a rectangle. An offset of zero is a symmetric halo
    /// (see [`draw_with_glow`](Self::draw_with_glow)); a non-zero one is a drop
    /// shadow, which is the only way to give a bare glyph — one with no fill or
    /// chip behind it — any lift at all.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_with_shadow(
        &self,
        canvas: &Canvas,
        x: f32,
        y: f32,
        shadow_color: Color,
        offset: (f32, f32),
        sigma: f32,
        paint: Option<&Paint>,
    ) {
        let mut p = paint.cloned().unwrap_or_default();
        if let Some(filter) =
            image_filters::drop_shadow(offset, (sigma, sigma), shadow_color, None, None, None)
        {
            p.set_image_filter(filter);
        }
        let dst = Rect::from_xywh(x, y, self.draw_width, self.draw_height);
        canvas.draw_image_rect_with_sampling_options(
            &self.image,
            None,
            dst,
            SamplingOptions::new(FilterMode::Linear, MipmapMode::None),
            &p,
        );
    }

    #[cfg(test)]
    fn image_dims(&self) -> (i32, i32) {
        (self.image.width(), self.image.height())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A 24x24 square SVG — content fills the whole viewBox.
    const SQUARE_SVG: &[u8] =
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><rect x="0" y="0" width="24" height="24"/></svg>"#;

    #[test]
    fn rasterizes_at_device_resolution_but_reports_logical_size() {
        // At 2x (Retina), a 36px logical icon must rasterize to a 72px raster
        // so it stays sharp under canvas.scale(2,2) — while layout still sees 36.
        set_render_scale(2.0);
        let svg = LoadedSvg::from_data(SQUARE_SVG, 36, 36, 1.0).unwrap();

        assert_eq!(svg.image_dims(), (72, 72), "raster should be at device res");
        assert_eq!(svg.width, 36.0, "layout width stays logical");
        assert_eq!(svg.height, 36.0, "layout height stays logical");
        assert_eq!(svg.draw_width, 36.0, "draw dst stays logical");

        // Reset so the default (Pi / non-HiDPI) path is 1:1.
        set_render_scale(1.0);
        let svg = LoadedSvg::from_data(SQUARE_SVG, 36, 36, 1.0).unwrap();
        assert_eq!(svg.image_dims(), (36, 36), "1x raster is 1:1");
        assert_eq!(svg.width, 36.0);
    }
}
