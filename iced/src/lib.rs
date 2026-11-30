//! MapLibre maps in [Iced](https://iced.rs) apps, drawn by mln-rs on Iced's
//! wgpu renderer through maplibre-rust-ui's engine.
//!
//! An app keeps an [`IcedMap`] in its state with the map it declares
//! ([`model::Inputs`]) and shows it in `view()` with a message to receive when
//! the map has new events or moved a marker:
//!
//! ```ignore
//! self.map.view(Message::Map)
//! ```
//!
//! The map draws into a texture of its own on Iced's wgpu device during
//! `Primitive::prepare`, before Iced draws its render pass, and samples that
//! texture directly into the pass with no copy. It asks for frames while it
//! loads, animates or follows a gesture, and takes mouse drags, wheels and
//! touches over its area.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use iced::advanced::layout;
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget;
use iced::advanced::{Layout, Shell, Widget};
use iced::keyboard;
use iced::mouse;
use iced::touch;
use iced::widget::shader::{self, Action, Shader, Viewport as IcedViewport};
use iced::window;
use iced::{Event as IcedEvent, Length, Point, Rectangle, Size as IcedSize, Vector};
pub use maplibre_rust_ui::component::MarkerPlace;
use maplibre_rust_ui::component::{Component, Press};
use maplibre_rust_ui::geo::ScreenCoordinate;
use maplibre_rust_ui::gestures::{Input, Modes};
pub use maplibre_rust_ui::model;
use maplibre_rust_ui::model::{Command, Event, Inputs, Record};
use maplibre_rust_ui::style::size::Size;
use maplibre_rust_ui::{Phase, Viewport, wgpu};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static MAPS: RefCell<HashMap<u64, Slot>> = RefCell::new(HashMap::new());
}

/// The map's thread-local state, kept on the UI/render thread so Iced's
/// `Send + Sync` shader primitives reach the `!Send` core `Component` safely.
struct Slot {
    component: Component,
    events: Vec<Event>,
    record: Option<Record>,
    places: Vec<MarkerPlace>,
    places_changed: bool,
    again: bool,
    bounds: Option<Rectangle>,
    buttons: Vec<mouse::Button>,
    touches: HashMap<touch::Finger, u32>,
    next_touch: u32,
    modifiers: keyboard::Modifiers,
    /// Bumped each time a new texture is created so the pipeline refreshes its
    /// bind group.
    texture: Option<(u64, wgpu::Texture)>,
    texture_gen: u64,
}

fn with_slot<R>(id: u64, f: impl FnOnce(&mut Slot) -> R) -> Option<R> {
    MAPS.with(|maps| maps.borrow_mut().get_mut(&id).map(f))
}

/// A map in an Iced application, and what the app knows of it.
pub struct IcedMap {
    id: u64,
}

impl IcedMap {
    /// A map as `inputs` declares it, made at its first frame.
    #[must_use]
    pub fn new(inputs: Inputs) -> IcedMap {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let slot = Slot {
            component: Component::with_inputs(inputs),
            events: Vec::new(),
            record: None,
            places: Vec::new(),
            places_changed: false,
            again: true,
            bounds: None,
            buttons: Vec::new(),
            touches: HashMap::new(),
            next_touch: 1,
            modifiers: keyboard::Modifiers::default(),
            texture: None,
            texture_gen: 0,
        };
        MAPS.with(|maps| {
            maps.borrow_mut().insert(id, slot);
        });
        IcedMap { id }
    }

    /// The map the app declares now. The map takes what changed at its next
    /// frame: a camera moves only when its value changes.
    pub fn set_inputs(&mut self, inputs: Inputs) {
        with_slot(self.id, |slot| {
            slot.component.set_inputs(inputs);
            slot.again = true;
        });
    }

    /// The map the app declared last.
    #[must_use]
    pub fn inputs(&self) -> Inputs {
        with_slot(self.id, |slot| slot.component.inputs().clone()).expect("live map")
    }

    /// Sends the map `command`, which starts at its next frame.
    pub fn command(&mut self, command: Command) {
        with_slot(self.id, |slot| {
            slot.component.send(command);
            slot.again = true;
        });
    }

    /// Gives the map the image the content names `src`, as an encoded file.
    ///
    /// # Errors
    ///
    /// Why the image didn't decode.
    pub fn add_image(&mut self, src: &str, bytes: &[u8]) -> Result<(), String> {
        with_slot(self.id, |slot| {
            let added = slot.component.add_image(src, bytes);
            if added.is_ok() {
                slot.again = true;
            }
            added
        })
        .unwrap_or_else(|| Err("maplibre: map is gone".to_owned()))
    }

    /// The events since the last call, of those the app listens for.
    pub fn take_events(&mut self) -> Vec<Event> {
        with_slot(self.id, |slot| std::mem::take(&mut slot.events)).unwrap_or_default()
    }

    /// The map's record: its camera at rest, whether everything in view has
    /// loaded, the last click and context menu, the last failure and the
    /// style's attribution.
    #[must_use]
    pub fn record(&self) -> Option<Record> {
        with_slot(self.id, |slot| slot.record.clone()).flatten()
    }

    /// Where the content's markers at places put their anchors, on the map as
    /// its last frame drew it.
    #[must_use]
    pub fn marker_places(&self) -> Vec<MarkerPlace> {
        with_slot(self.id, |slot| slot.places.clone()).unwrap_or_default()
    }

    /// Where the map was shown last, in Iced's logical pixels.
    #[must_use]
    pub fn bounds(&self) -> Option<Rectangle> {
        with_slot(self.id, |slot| slot.bounds).flatten()
    }

    /// Why the map couldn't be made, if it couldn't.
    #[must_use]
    pub fn error(&self) -> Option<String> {
        with_slot(self.id, |slot| slot.component.refused().map(str::to_owned)).flatten()
    }

    /// Whether the map wants another frame drawn.
    #[must_use]
    pub fn needs_redraw(&self) -> bool {
        with_slot(self.id, |slot| slot.again || !slot.events.is_empty() || slot.places_changed).unwrap_or(false)
    }

    /// The map widget, filling its container. It sends `on_update` when the
    /// map has events to take or a marker moved.
    pub fn view<Message: Clone + 'static>(&self, on_update: Message) -> Shader<Message, MapProgram<Message>> {
        Shader::new(MapProgram { id: self.id, on_update }).width(Length::Fill).height(Length::Fill)
    }
}

impl Drop for IcedMap {
    fn drop(&mut self) {
        MAPS.with(|maps| {
            maps.borrow_mut().remove(&self.id);
        });
    }
}

/// The shader program behind [`IcedMap::view`].
pub struct MapProgram<Message> {
    id: u64,
    on_update: Message,
}

impl<Message: Clone + 'static> shader::Program<Message> for MapProgram<Message> {
    type State = ();
    type Primitive = MapPrimitive;

    fn update(
        &self,
        _state: &mut Self::State,
        event: &IcedEvent,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        with_slot(self.id, |slot| {
            slot.bounds = Some(bounds);
            let local = |at: Point| ScreenCoordinate::new(f64::from(at.x - bounds.x), f64::from(at.y - bounds.y));
            match event {
                IcedEvent::Window(window::Event::RedrawRequested(_)) => {
                    let notify = !slot.events.is_empty() || slot.places_changed;
                    slot.places_changed = false;
                    if notify {
                        return Some(Action::publish(self.on_update.clone()));
                    }
                    if slot.again {
                        return Some(Action::request_redraw());
                    }
                    None
                }
                IcedEvent::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                    slot.modifiers = *modifiers;
                    None
                }
                IcedEvent::Mouse(mouse::Event::ButtonPressed(button)) => {
                    if !matches!(button, mouse::Button::Left | mouse::Button::Right) {
                        return None;
                    }
                    let pos = cursor.position_in(bounds)?;
                    if slot.buttons.contains(button) {
                        return None;
                    }
                    slot.buttons.push(*button);
                    let secondary = *button == mouse::Button::Right;
                    let modes = Modes { rotate: secondary, ..key_modes(slot.modifiers) };
                    let press = Press {
                        id: 0,
                        phase: Phase::Down,
                        x: f64::from(pos.x),
                        y: f64::from(pos.y),
                        touch: false,
                        secondary,
                        modes,
                    };
                    slot.component.pointer(&press);
                    slot.again = true;
                    Some(Action::request_redraw().and_capture())
                }
                IcedEvent::Mouse(mouse::Event::ButtonReleased(button)) => {
                    if !slot.buttons.contains(button) {
                        return None;
                    }
                    slot.buttons.retain(|other| other != button);
                    let at = cursor.position().map(local).unwrap_or_else(|| ScreenCoordinate::new(0.0, 0.0));
                    let secondary = *button == mouse::Button::Right;
                    let press = Press {
                        id: 0,
                        phase: Phase::Up,
                        x: at.x,
                        y: at.y,
                        touch: false,
                        secondary,
                        modes: Modes::default(),
                    };
                    slot.component.pointer(&press);
                    slot.again = true;
                    Some(Action::request_redraw().and_capture())
                }
                IcedEvent::Mouse(mouse::Event::CursorMoved { position }) if !slot.buttons.is_empty() => {
                    let at = local(*position);
                    let press = Press {
                        id: 0,
                        phase: Phase::Move,
                        x: at.x,
                        y: at.y,
                        touch: false,
                        secondary: false,
                        modes: Modes::default(),
                    };
                    slot.component.pointer(&press);
                    slot.again = true;
                    Some(Action::request_redraw().and_capture())
                }
                IcedEvent::Mouse(mouse::Event::WheelScrolled { delta }) => {
                    let pos = cursor.position_in(bounds)?;
                    // Iced's positive y scrolls up, which zooms in.
                    let (discrete, zoom) = match *delta {
                        mouse::ScrollDelta::Lines { y, .. } => (true, f64::from(y) / 3.0),
                        mouse::ScrollDelta::Pixels { y, .. } => (false, f64::from(y) / 300.0),
                    };
                    let position = ScreenCoordinate::new(f64::from(pos.x), f64::from(pos.y));
                    let pan = ScreenCoordinate::new(0.0, 0.0);
                    slot.component.gesture(Input::Delta { position, discrete, pan, zoom, bearing: 0.0, pitch: 0.0 });
                    slot.again = true;
                    Some(Action::request_redraw().and_capture())
                }
                IcedEvent::Touch(event) => handle_touch(slot, *event, bounds, local),
                _ => None,
            }
        })
        .flatten()
    }

    fn draw(&self, _state: &Self::State, _cursor: mouse::Cursor, _bounds: Rectangle) -> Self::Primitive {
        MapPrimitive { id: self.id }
    }
}

fn handle_touch<Message>(
    slot: &mut Slot,
    event: touch::Event,
    bounds: Rectangle,
    local: impl Fn(Point) -> ScreenCoordinate,
) -> Option<Action<Message>> {
    let (finger, phase, at) = match event {
        touch::Event::FingerPressed { id, position } if bounds.contains(position) => (id, Phase::Down, local(position)),
        touch::Event::FingerPressed { .. } => return None,
        touch::Event::FingerMoved { id, position } => (id, Phase::Move, local(position)),
        touch::Event::FingerLifted { id, position } => (id, Phase::Up, local(position)),
        touch::Event::FingerLost { id, position } => (id, Phase::Cancel, local(position)),
    };
    let id = if phase == Phase::Down {
        let id = slot.next_touch;
        slot.next_touch = slot.next_touch.wrapping_add(1).max(1);
        slot.touches.insert(finger, id);
        id
    } else {
        let id = slot.touches.get(&finger).copied()?;
        if matches!(phase, Phase::Up | Phase::Cancel) {
            slot.touches.remove(&finger);
        }
        id
    };
    let press = Press { id, phase, x: at.x, y: at.y, touch: true, secondary: false, modes: Modes::default() };
    slot.component.pointer(&press);
    slot.again = true;
    Some(Action::request_redraw().and_capture())
}

/// What held keys make a mouse drag do: Control rotates and tilts, and Shift
/// zooms to a box, and makes a double click zoom out.
fn key_modes(keys: keyboard::Modifiers) -> Modes {
    Modes { rotate: keys.control(), box_zoom: keys.shift(), zoom_out: keys.shift() }
}

/// The custom wgpu primitive drawn by [`MapProgram`].
#[derive(Debug)]
pub struct MapPrimitive {
    id: u64,
}

/// The wgpu pipeline that blits each map's texture into Iced's render pass.
pub struct MapPipeline {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
    bound: HashMap<u64, (u64, wgpu::BindGroup)>,
}

impl shader::Pipeline for MapPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> MapPipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("maplibre iced blit"),
            source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("maplibre iced blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("maplibre iced blit"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("maplibre iced blit"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("maplibre iced blit"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(if format.is_srgb() { "fs_linear" } else { "fs" }),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        MapPipeline { layout, sampler, pipeline, bound: HashMap::new() }
    }

    fn trim(&mut self) {
        MAPS.with(|maps| {
            let maps = maps.borrow();
            self.bound.retain(|id, _| maps.contains_key(id));
        });
    }
}

impl shader::Primitive for MapPrimitive {
    type Pipeline = MapPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &IcedViewport,
    ) {
        let texture = with_slot(self.id, |slot| {
            slot.bounds = Some(*bounds);
            let logical = Size::new(bounds.width.round().max(1.0) as u32, bounds.height.round().max(1.0) as u32);
            let scale = viewport.scale_factor();
            let frame = slot.component.frame_texture(device, queue, Viewport { size: logical, scale });
            slot.events.extend(frame.posts.iter().map(|post| post.event));
            slot.record = slot.component.record();
            let places = slot.component.marker_places();
            if places != slot.places {
                slot.places = places;
                slot.places_changed = true;
            }
            slot.again = frame.again;
            if let Some(texture) = frame.texture {
                slot.texture_gen = slot.texture_gen.wrapping_add(1);
                slot.texture = Some((slot.texture_gen, texture));
            }
            slot.texture.clone()
        })
        .flatten();

        if let Some((generation, texture)) = texture
            && pipeline.bound.get(&self.id).is_none_or(|(bound_gen, _)| *bound_gen != generation)
        {
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("maplibre iced blit"),
                layout: &pipeline.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&pipeline.sampler) },
                ],
            });
            pipeline.bound.insert(self.id, (generation, group));
        }
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some((_, group)) = pipeline.bound.get(&self.id) else { return true };
        render_pass.set_pipeline(&pipeline.pipeline);
        render_pass.set_bind_group(0, group, &[]);
        render_pass.draw(0..3, 0..1);
        true
    }
}

/// Holds `content` over a map at `place`, with its anchor on the marker's
/// point, inside a `stack!` over [`IcedMap::view`]. Hides it when the place is
/// off the map or behind the globe. Iced doesn't turn or tilt widgets, so a
/// marker stays upright.
pub fn at_marker<W>(place: &MarkerPlace, content: W) -> Marker<W> {
    Marker { place: place.clone(), content }
}

/// A widget positioned at a [`MarkerPlace`] over the map.
pub struct Marker<W> {
    place: MarkerPlace,
    content: W,
}

impl<W> widget::Meta for Marker<W> {}

impl<W, Message, Theme, Renderer> Widget<Message, Theme, Renderer> for Marker<W>
where
    W: Widget<Message, Theme, Renderer>,
{
    fn tag(&self) -> widget::tree::Tag {
        self.content.tag()
    }

    fn state(&self) -> widget::tree::State {
        self.content.state()
    }

    fn diff(&mut self, tree: &mut widget::Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> IcedSize<Length> {
        IcedSize { width: Length::Fill, height: Length::Fill }
    }

    fn layout(&mut self, tree: &mut widget::Tree, renderer: &Renderer, limits: &layout::Limits) {
        self.content.layout(&mut tree.children[0], renderer, &layout::Limits::new(IcedSize::ZERO, limits.max));
        let child = tree.children[0].size;
        let x = self.place.x - self.place.anchor[0] * child.width;
        let y = self.place.y - self.place.anchor[1] * child.height;
        tree.children[0].translation = Vector::new(x, y);
        tree.size = limits.max;
    }

    fn operate(
        &mut self,
        tree: &mut widget::Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        if self.place.hidden {
            return;
        }
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().expect("marker has one child");
        self.content.operate(tree, layout, viewport, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &IcedEvent,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if self.place.hidden {
            return;
        }
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().expect("marker has one child");
        self.content.update(tree, event, layout, cursor, renderer, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.place.hidden {
            return mouse::Interaction::default();
        }
        let (layout, tree) = layout.iter(&tree.children).next().expect("marker has one child");
        self.content.mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if self.place.hidden {
            return;
        }
        let bounds = layout.bounds();
        if let Some(clipped) = bounds.intersection(viewport) {
            let (layout, tree) = layout.iter(&tree.children).next().expect("marker has one child");
            self.content.draw(tree, renderer, theme, style, layout, cursor, &clipped);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut widget::Tree,
        layout: Layout,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
        window: IcedSize,
    ) -> Vec<overlay::Element<'b, Message, Theme, Renderer>> {
        if self.place.hidden {
            return Vec::new();
        }
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().expect("marker has one child");
        self.content.overlay(tree, layout, renderer, viewport, translation, window)
    }
}
