//! Takes Hello Map for a walk offscreen, driving Iced's wgpu renderer without a
//! window: the map loads, flies to Zürich, a tap in the middle names Zürich HB,
//! which flying there puts there, and the places fit in view. It saves a frame
//! at each step in `target/tmp/hello-map-walk`. The map fetches its style and
//! tiles, so the walk only runs when asked:
//! `cargo test -p hello-map-iced -- --ignored`.
//!
//! `iced_wgpu`'s built-in `Headless` implementation requests `max_bind_groups: 2`,
//! which leaves out mln-rs's symbol layers; a windowed Iced app uses
//! `wgpu::Limits::default()`, so the walk creates `iced_wgpu::Engine` with
//! default limits to match.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hello_map_iced::HelloMap;
use iced::advanced::widget;
use iced::{Color, Event, Point, Size, Theme, mouse, window};
use iced_test::core::renderer::{self, Style as RendererStyle};
use iced_test::core::shell;
use iced_test::core::theme::Base;
use iced_test::core::window as core_window;
use iced_test::futures::futures::executor::block_on;
use iced_test::renderer::graphics::{Antialiasing, Shell, Viewport, color};
use iced_test::renderer::wgpu as iced_wgpu;
use iced_test::renderer::wgpu::wgpu;
use iced_test::runtime::user_interface::{self, UserInterface};
use iced_test::selector::Selector;

const LOGICAL_WIDTH: u32 = 900;
const LOGICAL_HEIGHT: u32 = 640;
const SCALE: f32 = 2.0;

struct Headless {
    renderer: iced_wgpu::Renderer,
    cache: Option<user_interface::Cache>,
    size: Size,
    viewport: Viewport,
    cursor: mouse::Cursor,
}

impl Headless {
    fn new() -> Headless {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .expect("a wgpu adapter is available");
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("hello-map-iced headless"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .expect("a wgpu device creates");
        let format =
            if color::GAMMA_CORRECTION { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm };
        let engine =
            iced_wgpu::Engine::new(&adapter, device, queue, format, Some(Antialiasing::MSAAx4), Shell::headless());
        let renderer = iced_wgpu::Renderer::new(engine, renderer::Settings::default());
        let size = Size::new(LOGICAL_WIDTH as f32, LOGICAL_HEIGHT as f32);
        let viewport = Viewport::with_physical_size(
            Size::new((LOGICAL_WIDTH as f32 * SCALE) as u32, (LOGICAL_HEIGHT as f32 * SCALE) as u32),
            renderer::Scale { window: 1.0, application: SCALE },
        );
        Headless {
            renderer,
            cache: Some(user_interface::Cache::default()),
            size,
            viewport,
            cursor: mouse::Cursor::Unavailable,
        }
    }

    fn events(&mut self, app: &mut HelloMap, events: &[Event]) {
        let mut bus = shell::Bus::new();
        let cache = self.cache.take().unwrap_or_default();
        let mut ui = UserInterface::build(app.view(), self.size, cache, &mut self.renderer);
        let _ =
            ui.update(&core_window::Headless, &shell::Waker::noop(), events, self.cursor, &mut self.renderer, &mut bus);
        self.cache = Some(ui.into_cache());
        for (message, _) in bus.drain() {
            app.update(message);
        }
    }

    fn click_label(&mut self, app: &mut HelloMap, label: &str) {
        let cache = self.cache.take().unwrap_or_default();
        let mut ui = UserInterface::build(app.view(), self.size, cache, &mut self.renderer);
        let mut operation = Selector::find(label);
        ui.operate(&self.renderer, &mut widget::operation::black_box(&mut operation));
        self.cache = Some(ui.into_cache());
        let target = match widget::Operation::finish(&operation) {
            widget::operation::Outcome::Some(Some(target)) => target,
            _ => panic!("button {label:?} was not found"),
        };
        let bounds = target.visible_bounds().expect("button is visible");
        self.click_at(app, bounds.center());
    }

    fn click_at(&mut self, app: &mut HelloMap, at: Point) {
        self.cursor = mouse::Cursor::Available(at);
        self.events(
            app,
            &[
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            ],
        );
    }

    fn frame(&mut self, app: &mut HelloMap) -> Vec<u8> {
        let mut bus = shell::Bus::new();
        let cache = self.cache.take().unwrap_or_default();
        let mut ui = UserInterface::build(app.view(), self.size, cache, &mut self.renderer);
        let _ = ui.update(
            &core_window::Headless,
            &shell::Waker::noop(),
            &[Event::Window(window::Event::RedrawRequested(Instant::now()))],
            self.cursor,
            &mut self.renderer,
            &mut bus,
        );
        let theme = Theme::Light;
        let base = theme.base();
        ui.draw(&mut self.renderer, &theme, &RendererStyle { text_color: base.text_color }, self.cursor);
        self.cache = Some(ui.into_cache());
        let pixels = self.renderer.screenshot(&self.viewport, Color::WHITE);
        for (message, _) in bus.drain() {
            app.update(message);
        }
        app.take_events();
        pixels
    }

    fn run_for(&mut self, app: &mut HelloMap, time: Duration) -> Vec<u8> {
        let end = Instant::now() + time;
        let mut pixels = Vec::new();
        while Instant::now() < end {
            pixels = self.frame(app);
            std::thread::sleep(Duration::from_millis(33));
        }
        pixels
    }

    fn save(&self, pixels: &[u8], app: &HelloMap, folder: &Path, name: &str) {
        let size = self.viewport.physical_size();
        let path = folder.join(format!("{name}.png"));
        image::save_buffer(&path, pixels, size.width, size.height, image::ColorType::Rgba8).expect("the frame saves");
        println!("{name}: {} · {}", path.display(), app.status);
    }
}

#[test]
#[ignore = "fetches the style and tiles from the network"]
fn walk() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hello-map-walk");
    std::fs::create_dir_all(&folder).expect("the folder can be made");
    let mut app = HelloMap::new();
    let mut headless = Headless::new();

    let pixels = headless.run_for(&mut app, Duration::from_secs(6));
    headless.save(&pixels, &app, &folder, "1-loaded");

    headless.click_label(&mut app, "Zürich");
    let pixels = headless.run_for(&mut app, Duration::from_secs(4));
    headless.save(&pixels, &app, &folder, "2-zurich");

    let bounds = app.map.bounds().expect("the map is shown");
    headless.click_at(&mut app, bounds.center());
    let pixels = headless.run_for(&mut app, Duration::from_secs(2));
    headless.save(&pixels, &app, &folder, "3-tapped");
    assert_eq!(app.status, "Zürich HB");

    headless.click_label(&mut app, "Places");
    let pixels = headless.run_for(&mut app, Duration::from_secs(3));
    headless.save(&pixels, &app, &folder, "4-places");
}
