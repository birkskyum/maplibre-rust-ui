//! MapLibre maps in [Dioxus Native](https://dioxuslabs.com) apps, drawn by
//! mln-rs on Blitz's wgpu renderer through maplibre-rust-ui's engine.
//!
//! An app makes a [`DioxusMap`] and its [`MapHandle`] with the map it declares
//! ([`model::Inputs`]), wraps the widget in `CustomWidgetAttr::new(map)` and
//! places it in an `<object data={attr} />`:
//!
//! ```ignore
//! let (map, handle) = maplibre_dioxus::DioxusMap::new(inputs);
//! let attr = dioxus_native::CustomWidgetAttr::new(map);
//! rsx! { object { style: "width: 100%; height: 100%; display: block;", "data": attr } }
//! ```
//!
//! The map renders into a `wgpu::Texture` of its own on Blitz's device during
//! `Widget::paint` and registers it with `anyrender` without a copy. Blitz
//! composes HTML and CSS overlays, including markers positioned with
//! [`at_marker_style`], directly over the map.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use anyrender::{AntiAliasing, PaintRef, PaintScene, RenderContext, ResourceId, Scene};
use blitz_dom::Widget;
use blitz_dom::node::ComputedStyles;
use blitz_traits::events::{BlitzPointerEvent, BlitzWheelDelta, MouseEventButton, UiEvent};
use dioxus_native::DeviceHandle;
use keyboard_types::Modifiers;
pub use maplibre_rust_ui::component::MarkerPlace;
use maplibre_rust_ui::component::{Component, Press};
use maplibre_rust_ui::geo::ScreenCoordinate;
use maplibre_rust_ui::gestures::{Input, Modes};
pub use maplibre_rust_ui::model;
use maplibre_rust_ui::model::{Command, Event, Inputs, Record};
use maplibre_rust_ui::style::size::Size;
use maplibre_rust_ui::{Phase, Viewport, wgpu};
use peniko::kurbo::{Affine, Rect};
use peniko::{Fill, ImageBrush, ImageSampler};

/// The wgpu limits for `dioxus_native::launch_cfg`, so that Blitz's device
/// runs mln-rs's shaders.
#[must_use]
pub fn wgpu_limits() -> wgpu::Limits {
    wgpu::Limits::default()
}

/// Formats an inline CSS `style` value that holds an element at `place` inside
/// a `position: relative` container that the map fills, with its anchor on the
/// marker's point and turning and tilting with the map when `place` asks.
#[must_use]
pub fn at_marker_style(place: &MarkerPlace) -> String {
    if place.hidden {
        return "display: none;".to_owned();
    }
    let ax = -place.anchor[0] * 100.0;
    let ay = -place.anchor[1] * 100.0;
    format!(
        "position: absolute; left: {:.2}px; top: {:.2}px; transform: translate({ax:.2}%, {ay:.2}%) rotate({:.2}deg) scaleY({:.4});",
        place.x, place.y, place.rotate, place.squash
    )
}

enum Action {
    SetInputs(Box<Inputs>),
    Command(Command),
    AddImage(String, Vec<u8>),
}

struct Shared {
    inputs: Inputs,
    pending: Vec<Action>,
    events: Vec<Event>,
    record: Option<Record>,
    places: Vec<MarkerPlace>,
    error: Option<String>,
    size: Option<[f32; 2]>,
}

/// A thread-safe handle to a [`DioxusMap`] mounted in a Dioxus Native tree.
#[derive(Clone)]
pub struct MapHandle {
    shared: Arc<Mutex<Shared>>,
}

impl MapHandle {
    /// The map the app declares now. The map takes what changed at its next
    /// frame: a camera moves only when its value changes.
    pub fn set_inputs(&self, inputs: Inputs) {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        shared.inputs = inputs.clone();
        shared.pending.push(Action::SetInputs(Box::new(inputs)));
    }

    /// The map the app declared last.
    #[must_use]
    pub fn inputs(&self) -> Inputs {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).inputs.clone()
    }

    /// Sends the map `command`, which starts at its next frame.
    pub fn command(&self, command: Command) {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).pending.push(Action::Command(command));
    }

    /// Gives the map the image the content names `src`, as an encoded file,
    /// decoded on the next frame.
    pub fn add_image(&self, src: impl Into<String>, bytes: Vec<u8>) {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).pending.push(Action::AddImage(src.into(), bytes));
    }

    /// The events since the last call, of those the app listens for.
    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut self.shared.lock().unwrap_or_else(PoisonError::into_inner).events)
    }

    /// The map's record: its camera at rest, whether everything in view has
    /// loaded, the last click and context menu, the last failure and the
    /// style's attribution.
    #[must_use]
    pub fn record(&self) -> Option<Record> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).record.clone()
    }

    /// Where the content's markers at places put their anchors, on the map as
    /// its last frame drew it.
    #[must_use]
    pub fn marker_places(&self) -> Vec<MarkerPlace> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).places.clone()
    }

    /// The map's last painted logical size `[width, height]`, in CSS pixels.
    #[must_use]
    pub fn size(&self) -> Option<[f32; 2]> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).size
    }

    /// Why the map couldn't be made, if it couldn't.
    #[must_use]
    pub fn error(&self) -> Option<String> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).error.clone()
    }
}

/// A Blitz custom [`Widget`] that draws a MapLibre map on Blitz's wgpu device.
pub struct DioxusMap {
    component: Component,
    shared: Arc<Mutex<Shared>>,
    notify: Option<Box<dyn Fn() + Send + Sync>>,
    gpu: Option<(wgpu::Device, wgpu::Queue)>,
    resource: Option<ResourceId>,
    again: bool,
    buttons: Vec<MouseEventButton>,
    touches: HashMap<i32, u32>,
    next_touch: u32,
}

impl DioxusMap {
    /// A map as `inputs` declares it, and its handle for commands and events.
    #[must_use]
    pub fn new(inputs: Inputs) -> (DioxusMap, MapHandle) {
        Self::build(inputs, None)
    }

    /// Like [`new`](Self::new), calling `on_update` whenever the map emits an
    /// event or moves a marker so the Dioxus component can refresh its signals.
    #[must_use]
    pub fn with_notify(inputs: Inputs, on_update: impl Fn() + Send + Sync + 'static) -> (DioxusMap, MapHandle) {
        Self::build(inputs, Some(Box::new(on_update)))
    }

    fn build(inputs: Inputs, notify: Option<Box<dyn Fn() + Send + Sync>>) -> (DioxusMap, MapHandle) {
        let shared = Arc::new(Mutex::new(Shared {
            inputs: inputs.clone(),
            pending: Vec::new(),
            events: Vec::new(),
            record: None,
            places: Vec::new(),
            error: None,
            size: None,
        }));
        let map = DioxusMap {
            component: Component::with_inputs(inputs),
            shared: Arc::clone(&shared),
            notify,
            gpu: None,
            resource: None,
            again: true,
            buttons: Vec::new(),
            touches: HashMap::new(),
            next_touch: 1,
        };
        (map, MapHandle { shared })
    }

    fn drain_actions(&mut self) {
        let actions = std::mem::take(&mut self.shared.lock().unwrap_or_else(PoisonError::into_inner).pending);
        for action in actions {
            match action {
                Action::SetInputs(inputs) => self.component.set_inputs(*inputs),
                Action::Command(command) => self.component.send(command),
                Action::AddImage(src, bytes) => {
                    if let Err(error) = self.component.add_image(&src, &bytes) {
                        self.shared.lock().unwrap_or_else(PoisonError::into_inner).error = Some(error);
                    }
                }
            }
            self.again = true;
        }
    }

    fn pointer(&mut self, event: &BlitzPointerEvent, phase: Phase) {
        let x = f64::from(event.coords.page_x);
        let y = f64::from(event.coords.page_y);
        if event.is_finger() || event.is_pen() {
            let raw = event.id.as_i32();
            let id = if phase == Phase::Down {
                let id = self.next_touch;
                self.next_touch = self.next_touch.wrapping_add(1).max(1);
                self.touches.insert(raw, id);
                id
            } else {
                let Some(id) = self.touches.get(&raw).copied() else { return };
                if matches!(phase, Phase::Up | Phase::Cancel) {
                    self.touches.remove(&raw);
                }
                id
            };
            self.component.pointer(&Press { id, phase, x, y, touch: true, secondary: false, modes: Modes::default() });
            self.again = true;
            return;
        }
        match phase {
            Phase::Down => {
                if !matches!(event.button, MouseEventButton::Main | MouseEventButton::Secondary) {
                    return;
                }
                if self.buttons.contains(&event.button) {
                    return;
                }
                self.buttons.push(event.button);
                let secondary = event.button == MouseEventButton::Secondary;
                let modes = Modes { rotate: secondary, ..key_modes(event.mods) };
                self.component.pointer(&Press { id: 0, phase: Phase::Down, x, y, touch: false, secondary, modes });
                self.again = true;
            }
            Phase::Move => {
                if self.buttons.is_empty() {
                    return;
                }
                self.component.pointer(&Press {
                    id: 0,
                    phase: Phase::Move,
                    x,
                    y,
                    touch: false,
                    secondary: false,
                    modes: Modes::default(),
                });
                self.again = true;
            }
            Phase::Up => {
                if !self.buttons.contains(&event.button) {
                    return;
                }
                self.buttons.retain(|other| *other != event.button);
                let secondary = event.button == MouseEventButton::Secondary;
                self.component.pointer(&Press {
                    id: 0,
                    phase: Phase::Up,
                    x,
                    y,
                    touch: false,
                    secondary,
                    modes: Modes::default(),
                });
                self.again = true;
            }
            Phase::Cancel => {
                if self.buttons.is_empty() {
                    return;
                }
                self.buttons.clear();
                self.component.pointer(&Press {
                    id: 0,
                    phase: Phase::Cancel,
                    x,
                    y,
                    touch: false,
                    secondary: false,
                    modes: Modes::default(),
                });
                self.again = true;
            }
        }
    }
}

impl Widget for DioxusMap {
    fn can_create_surfaces(&mut self, render_ctx: &mut dyn RenderContext) {
        if let Some(context) = render_ctx.renderer_specific_context()
            && let Ok(handle) = context.downcast::<DeviceHandle>()
        {
            self.gpu = Some((handle.device.clone(), handle.queue.clone()));
            self.again = true;
        }
    }

    fn destroy_surfaces(&mut self) {
        self.component.release();
        self.gpu = None;
        self.resource = None;
    }

    fn requires_redraw(&self) -> bool {
        let pending = !self.shared.lock().unwrap_or_else(PoisonError::into_inner).pending.is_empty();
        self.again || pending
    }

    fn handle_event(&mut self, event: &UiEvent) {
        match event {
            UiEvent::PointerDown(e) => self.pointer(e, Phase::Down),
            UiEvent::PointerMove(e) => self.pointer(e, Phase::Move),
            UiEvent::PointerUp(e) => self.pointer(e, Phase::Up),
            UiEvent::PointerCancel(e) => self.pointer(e, Phase::Cancel),
            UiEvent::Wheel(e) => {
                let (discrete, zoom) = match e.delta {
                    BlitzWheelDelta::Lines(_, y) => (true, y / 3.0),
                    BlitzWheelDelta::Pixels(_, y) => (false, y / 300.0),
                };
                let position = ScreenCoordinate::new(f64::from(e.coords.page_x), f64::from(e.coords.page_y));
                let pan = ScreenCoordinate::new(0.0, 0.0);
                self.component.gesture(Input::Delta { position, discrete, pan, zoom, bearing: 0.0, pitch: 0.0 });
                self.again = true;
            }
            _ => {}
        }
    }

    fn paint(
        &mut self,
        render_ctx: &mut dyn RenderContext,
        _styles: &ComputedStyles,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Scene {
        let mut scene = Scene::new();
        if width == 0 || height == 0 {
            return scene;
        }
        if self.gpu.is_none() {
            self.can_create_surfaces(render_ctx);
        }
        let Some((device, queue)) = self.gpu.clone() else {
            return scene;
        };
        self.drain_actions();

        let scale = scale.max(1.0);
        let logical_w = (f64::from(width) / scale).round().max(1.0) as u32;
        let logical_h = (f64::from(height) / scale).round().max(1.0) as u32;
        let viewport = Viewport { size: Size::new(logical_w, logical_h), scale: scale as f32 };
        let frame = self.component.frame_texture(&device, &queue, viewport);
        self.again = frame.again;

        if let Some(texture) = frame.texture {
            if let Some(old) = self.resource.take() {
                render_ctx.unregister_resource(old);
            }
            if let Ok(id) = render_ctx.try_register_custom_resource(Box::new(texture)) {
                self.resource = Some(id);
            }
        }

        let places = self.component.marker_places();
        let record = self.component.record();
        let error = self.component.refused().map(str::to_owned);
        let notify = {
            let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            let had_events = !frame.posts.is_empty();
            shared.events.extend(frame.posts.iter().map(|post| post.event));
            let places_changed = shared.places != places;
            let error_changed = shared.error != error;
            shared.places = places;
            shared.record = record;
            shared.error = error;
            shared.size = Some([logical_w as f32, logical_h as f32]);
            had_events || places_changed || error_changed
        };
        if notify && let Some(callback) = &self.notify {
            callback();
        }

        if let Some(image) = self.resource {
            scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                PaintRef::Resource(ImageBrush { image, sampler: ImageSampler::default() }),
                None,
                &Rect::from_origin_size((0.0, 0.0), (f64::from(width), f64::from(height))),
                AntiAliasing::Disabled,
            );
        }
        scene
    }
}

/// What held keys make a mouse drag do: Control rotates and tilts, and Shift
/// zooms to a box, and makes a double click zoom out.
fn key_modes(keys: Modifiers) -> Modes {
    Modes {
        rotate: keys.contains(Modifiers::CONTROL),
        box_zoom: keys.contains(Modifiers::SHIFT),
        zoom_out: keys.contains(Modifiers::SHIFT),
    }
}
