//! Takes Hello Map for a walk offscreen, rendering Dioxus Native's DOM with
//! Vello on wgpu: the map loads, flies to Zürich, a tap in the middle names
//! Zürich HB, which flying there puts there, and the places fit in view. It
//! saves a frame at each step in `target/tmp/hello-map-walk`. The map fetches
//! its style and tiles, so the walk only runs when asked:
//! `cargo test -p hello-map-dioxus -- --ignored`.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use anyrender::{
    AntiAliasing, BoxShadowKind, Filter, Glyph, MaskMode, NonUniformRoundedRect, NormalizedCoord, Paint, PaintRef,
    PaintScene, RegisterResourceError, RegisterResourceErrorKind, RenderContext, ResourceId,
};
use anyrender_vello::VelloScenePainter;
use blitz_dom::{Document, DocumentConfig};
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, PointerCoords, PointerDetails, UiEvent,
};
use blitz_traits::shell::Viewport;
use dioxus::prelude::VirtualDom;
use dioxus_native_dom::DioxusDocument;
use kurbo::{Affine, Rect, Shape, Stroke, Vec2};
use peniko::{BlendMode, BrushRef, Color, Fill, FontData, ImageBrush, ImageData, StyleRef};
use rustc_hash::FxHashMap;
use vello::{Renderer as VelloRenderer, RendererOptions, Scene as VelloScene};
use wgpu_context::{BufferRenderer, BufferRendererConfig, DeviceHandle, WGPUContext};

/// Wraps a Vello scene with the `DeviceHandle` and external `wgpu::Texture`
/// registry a Blitz custom widget needs, matching `VelloWindowRenderer`.
struct OffscreenPainter<'a> {
    scene: &'a mut VelloScene,
    vello: &'a mut VelloRenderer,
    device_handle: &'a DeviceHandle,
    textures: &'a mut FxHashMap<ResourceId, ImageData>,
}

impl RenderContext for OffscreenPainter<'_> {
    fn try_register_custom_resource(&mut self, resource: Box<dyn Any>) -> Result<ResourceId, RegisterResourceError> {
        if let Ok(texture) = resource.downcast::<anyrender_vello::wgpu::Texture>() {
            let id = ResourceId::new();
            self.textures.insert(id, self.vello.register_texture(*texture));
            Ok(id)
        } else {
            Err(RegisterResourceErrorKind::UnsupportedResourceKind.into())
        }
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        if let Some(handle) = self.textures.remove(&resource_id) {
            self.vello.unregister_texture(handle);
        }
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn Any>> {
        Some(Box::new(self.device_handle.clone()))
    }
}

impl PaintScene for OffscreenPainter<'_> {
    fn reset(&mut self) {
        self.scene.reset();
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        VelloScenePainter::new(self.scene).push_layer(fill, blend, alpha, transform, clip, filter, backdrop_filter);
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        VelloScenePainter::new(self.scene).push_clip_layer(fill, transform, clip);
    }

    fn push_mask_layer(&mut self, fill: Fill, mode: MaskMode, transform: Affine, clip: &impl Shape) {
        VelloScenePainter::new(self.scene).push_mask_layer(fill, mode, transform, clip);
    }

    fn pop_layer(&mut self) {
        VelloScenePainter::new(self.scene).pop_layer();
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        paint: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        VelloScenePainter::new(self.scene).stroke(style, transform, paint, brush_transform, shape, anti_aliasing);
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        paint: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        let paint: PaintRef<'a> = paint.into();
        if let Paint::Resource(brush) = paint {
            let brush_ref = match self.textures.get(&brush.image) {
                Some(handle) => BrushRef::Image(ImageBrush { image: handle, sampler: brush.sampler }),
                None => BrushRef::Solid(Color::TRANSPARENT),
            };
            self.scene.fill(style, transform, brush_ref, brush_transform, shape);
            return;
        }
        VelloScenePainter::new(self.scene).fill(style, transform, paint, brush_transform, shape, anti_aliasing);
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'a mut self,
        font: &'a FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        paint: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
        _anti_aliasing: AntiAliasing,
    ) {
        let brush_ref: BrushRef<'_> = paint.into().into();
        self.scene
            .draw_glyphs(font)
            .font_size(font_size)
            .hint(hint)
            .normalized_coords(normalized_coords)
            .font_embolden(vello::FontEmbolden::new(kurbo::Diagonal2::new(embolden.x, embolden.y)))
            .brush(brush_ref)
            .brush_alpha(brush_alpha)
            .transform(transform)
            .glyph_transform(glyph_transform.map(|transform| Affine::FLIP_Y * transform * Affine::FLIP_Y))
            .draw(style, glyphs.map(|g| vello::Glyph { id: g.id, x: g.x, y: g.y }));
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        VelloScenePainter::new(self.scene).draw_box_shadow(transform, box_shape, offset, spread, std_dev, color, kind);
    }
}

/// Offscreen Vello renderer for headless Dioxus Native walks.
struct OffscreenRenderer {
    buffer: BufferRenderer,
    vello: VelloRenderer,
    scene: VelloScene,
    textures: FxHashMap<ResourceId, ImageData>,
}

impl OffscreenRenderer {
    fn new(width: u32, height: u32) -> OffscreenRenderer {
        let mut context = WGPUContext::with_features_and_limits(None, Some(maplibre_dioxus::wgpu_limits()));
        let buffer = pollster::block_on(context.create_buffer_renderer(BufferRendererConfig {
            width,
            height,
            usage: anyrender_vello::wgpu::TextureUsages::STORAGE_BINDING,
        }))
        .expect("a compatible wgpu device is available");
        let vello = VelloRenderer::new(
            buffer.device(),
            RendererOptions {
                use_cpu: false,
                num_init_threads: std::num::NonZeroUsize::new(1),
                antialiasing_support: vello::AaSupport::area_only(),
                pipeline_cache: None,
            },
        )
        .expect("vello renderer creates");
        OffscreenRenderer { buffer, vello, scene: VelloScene::new(), textures: FxHashMap::default() }
    }

    fn render(&mut self, doc: &mut DioxusDocument, scale: f64, width: u32, height: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (width * height * 4) as usize];
        self.scene.reset();
        let mut painter = OffscreenPainter {
            scene: &mut self.scene,
            vello: &mut self.vello,
            device_handle: &self.buffer.device_handle,
            textures: &mut self.textures,
        };
        painter.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            Color::WHITE,
            None,
            &Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            AntiAliasing::Disabled,
        );
        {
            let mut base = doc.inner.borrow_mut();
            blitz_paint::paint_scene(&mut painter, &mut base, scale, width, height, 0, 0);
        }
        for handle in self.textures.values() {
            self.vello.mark_override_image_dirty(handle);
        }
        let params =
            vello::RenderParams { base_color: Color::WHITE, width, height, antialiasing_method: vello::AaConfig::Area };
        let texture_view = self.buffer.target_texture_view();
        self.vello
            .render_to_texture(self.buffer.device(), self.buffer.queue(), &self.scene, &texture_view, &params)
            .expect("vello renders");
        self.buffer.copy_texture_to_buffer(&mut buf);
        buf
    }
}

fn pointer(x: f32, y: f32, pressed: bool) -> BlitzPointerEvent {
    BlitzPointerEvent {
        id: BlitzPointerId::MOUSE,
        is_primary: true,
        coords: PointerCoords { page_x: x, page_y: y, screen_x: x, screen_y: y, client_x: x, client_y: y },
        button: MouseEventButton::Main,
        buttons: if pressed { MouseEventButtons::Primary } else { MouseEventButtons::None },
        mods: Default::default(),
        details: PointerDetails::default(),
        element: Default::default(),
        active_pointers: Default::default(),
    }
}

fn click(doc: &mut DioxusDocument, x: f32, y: f32) {
    doc.handle_ui_event(UiEvent::PointerMove(pointer(x, y, false)));
    doc.handle_ui_event(UiEvent::PointerDown(pointer(x, y, true)));
    doc.handle_ui_event(UiEvent::PointerUp(pointer(x, y, false)));
}

fn center_of(doc: &DioxusDocument, selector: &str) -> (f32, f32) {
    let base = doc.inner.borrow();
    let id = base.query_selector(selector).expect("valid selector").expect("element exists");
    let node = base.get_node(id).expect("node exists");
    let pos = node.absolute_position(0.0, 0.0);
    let size = node.final_layout().size;
    (pos.x + size.width / 2.0, pos.y + size.height / 2.0)
}

fn text_of(doc: &DioxusDocument, selector: &str) -> String {
    let base = doc.inner.borrow();
    let id = base.query_selector(selector).expect("valid selector").expect("element exists");
    base.get_node(id).expect("node exists").text_content()
}

fn step(doc: &mut DioxusDocument, renderer: &mut OffscreenRenderer, waker: &Waker) -> Vec<u8> {
    let cx = Context::from_waker(waker);
    doc.poll(Some(cx));
    doc.inner.borrow_mut().resolve(0.0);
    renderer.render(doc, 2.0, 1800, 1280)
}

fn run_for(doc: &mut DioxusDocument, renderer: &mut OffscreenRenderer, waker: &Waker, time: Duration) -> Vec<u8> {
    let end = Instant::now() + time;
    let mut pixels = Vec::new();
    while Instant::now() < end {
        pixels = step(doc, renderer, waker);
        std::thread::sleep(Duration::from_millis(33));
    }
    pixels
}

fn save(pixels: &[u8], doc: &DioxusDocument, folder: &Path, name: &str) {
    let path = folder.join(format!("{name}.png"));
    image::save_buffer(&path, pixels, 1800, 1280, image::ColorType::Rgba8).expect("the frame saves");
    println!("{name}: {} · {}", path.display(), text_of(doc, "#status"));
}

#[test]
#[ignore = "fetches the style and tiles from the network"]
fn walk() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hello-map-walk");
    std::fs::create_dir_all(&folder).expect("the folder can be made");

    let mut doc = DioxusDocument::new(
        VirtualDom::new(hello_map_dioxus::app),
        DocumentConfig { viewport: Some(Viewport::new(1800, 1280, 2.0, Default::default())), ..Default::default() },
    );
    doc.initial_build();
    doc.inner.borrow_mut().resolve(0.0);

    let mut renderer = OffscreenRenderer::new(1800, 1280);
    let waker = Waker::noop();

    let pixels = run_for(&mut doc, &mut renderer, waker, Duration::from_secs(6));
    save(&pixels, &doc, &folder, "1-loaded");

    let (x, y) = center_of(&doc, "#zurich");
    click(&mut doc, x, y);
    let pixels = run_for(&mut doc, &mut renderer, waker, Duration::from_secs(4));
    save(&pixels, &doc, &folder, "2-zurich");

    let (mx, my) = center_of(&doc, "#map");
    click(&mut doc, mx, my);
    let pixels = run_for(&mut doc, &mut renderer, waker, Duration::from_secs(2));
    save(&pixels, &doc, &folder, "3-tapped");
    assert_eq!(text_of(&doc, "#status"), "Zürich HB");

    let (px, py) = center_of(&doc, "#places");
    click(&mut doc, px, py);
    let pixels = run_for(&mut doc, &mut renderer, waker, Duration::from_secs(3));
    save(&pixels, &doc, &folder, "4-places");
}
