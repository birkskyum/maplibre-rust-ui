//! The map, through mln-rs's runtime, whose API mirrors
//! maplibre-native-ffi's C API one to one.
//!
//! The map lives on the runtime's thread and takes commands from the host's,
//! which run in order there and report later through their completions. A
//! snapshot of the map's state, which the host reads at any time, places
//! markers and clicks, and gives the gestures the camera to move. The render
//! session renders into what the host attached it to: the host's textures on
//! the host's thread, while the host services it, or a surface on a thread of
//! its own.
//!
//! The map's animations run on the host's clock, so they follow a host that
//! drives its own clock, as an agent drives an Exact app's. Tiles load in
//! real time.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mln_engine::camera::{
    AnimationOptions, BoundOptions, CameraOptions, CameraUpdate, CameraUpdateMode, MapProjection, MapView,
};
use mln_engine::geo::{EdgeInsets, ScreenCoordinate};
use mln_engine::gestures::{GestureEvent, GestureOptions, GestureRecognizer, Input};
use mln_engine::map::{MapEvent, MapMode};
use mln_runtime::{
    AcquiredFrame, Applied, AttachOptions, BorrowedRing, CameraFitArea, CameraFitOptions, CameraFitUpdate, Completion,
    ConsumerSync, DemandMode, Driver, DriverWork, ErrorKind, EventMask, FrameDemand, FrameDisposition, GpuSync,
    LogicalExtent, MapOptions, MapSnapshot, RenderSession, RenderTarget, RenderedQueryGeometry, RenderedQueryOptions,
    Runtime, SourceInfo, SyncKind, SyncKinds,
};
use mln_style::bitmap::PremultipliedImage;
use mln_style::geo::{LatLng, LatLngBounds, WrapMode};
use mln_style::size::Size;
use serde_json::Value as Json;

use crate::content::{self, Base};
use crate::model::{
    self, Camera, CameraChange, Click, Command, Content, Event, Inputs, LngLat, Options, Padding, Point, Record,
};
use crate::offline::{self, Regions};
use crate::requests;
use crate::shared;
use crate::snapshot::{Scene, SnapshotFiles, Snapshotter};

/// How long a touch stays still to be a long press, in milliseconds: iOS's
/// `UILongPressGestureRecognizer` default, and about Android's.
const LONG_PRESS_MS: f64 = 500.0;

/// How far a press may move and still be a click, in logical pixels: the
/// recognizer's tolerance, for the clicks the engine finds while gestures
/// don't move the map.
const CLICK_TOLERANCE: f64 = 3.0;

/// The longest side of a snapshot, in points.
const SNAPSHOT_SIDE: u32 = 4096;

/// The size of the map in logical pixels, and the physical pixels in one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub size: Size,
    pub scale: f32,
}

/// A pointer on the map, in its logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    pub id: u32,
    pub phase: Phase,
    pub x: f64,
    pub y: f64,
    /// A finger or a pen, rather than a mouse.
    pub touch: bool,
    /// The secondary mouse button.
    pub secondary: bool,
    /// The host's clock, in milliseconds.
    pub at_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}

/// The map, its render session, and what the host knows of them.
pub struct Engine {
    session: RenderSession,
    /// The session's work, which the host's thread runs, for a session the
    /// host drives.
    driver: Option<DriverWork>,
    map: mln_runtime::Map,
    runtime: Runtime,
    /// Whether the target holds a frame of its size.
    drawn: bool,
    /// The view of the last frame drawn, which markers are placed for.
    drawn_view: Option<MapView>,
    /// The map update that the last frame showed.
    drawn_update: u64,
    demands: u64,
    /// The map's events, which the runtime's thread hands over.
    events: Arc<Mutex<Vec<MapEvent>>>,
    snapshot: MapSnapshot,
    gestures: GestureRecognizer<mln_runtime::Map>,
    /// Whether wheels and trackpads zoom the map.
    scroll_zoom: bool,
    /// Pointers down on the map.
    pointers: u32,
    /// The pointers down that haven't moved, for long presses and clicks
    /// while gestures don't move the map.
    presses: Vec<Press>,
    /// The pointers whose last press was the secondary mouse button, whose
    /// taps open a context menu.
    secondary: Vec<u32>,
    /// Clicks the surface found itself, each a click or a context menu.
    clicks: Vec<(ScreenCoordinate, Event)>,
    /// Clicks whose features the session is finding.
    asked: Vec<Asked>,
    /// A `fitBounds` on its way to the map.
    fit: Option<Completion<Applied>>,
    /// The arguments the map last took.
    applied: Inputs,
    style: StyleState,
    /// The content on the style, and whether `applied.content` differs.
    held: Content,
    content_changed: bool,
    /// The content's commands that haven't reported yet.
    sent: Vec<content::Sent>,
    sources: Option<Completion<Vec<SourceInfo>>>,
    /// The camera last reported at rest.
    rest: Camera,
    loaded: bool,
    /// Whether the load waits for the sources' answer.
    load_pending: bool,
    animating: bool,
    /// Whether the session renders into images it shares, whose frames the
    /// host draws, and the newest of them, which the host hasn't taken yet.
    shares_frames: bool,
    newest: Option<AcquiredFrame>,
    click: Option<Click>,
    contextmenu: Option<Click>,
    error: Option<String>,
    /// The last failure that refuses the canvas, until the surface reports it.
    refusal: Option<String>,
    attribution: String,
    /// What the map shows from the camera at rest, and the camera it is for.
    bounds: Option<[[f64; 2]; 2]>,
    bounds_of: Option<Camera>,
    /// The bounds asked for a camera that came to rest, whose `moveend`
    /// waits for them.
    bounding: Option<(Camera, Completion<LatLngBounds>)>,
    /// The app's offline regions, and what the runtime reported of their
    /// downloads since the last frame.
    regions: Regions,
    /// A snapshot the app asked for, which the next frame starts, the one on
    /// its way, and the last one taken: what the record has of it, until the
    /// next event, and its PNG.
    snapshot_asked: Option<(Size, f32)>,
    snapshotter: Option<Snapshotter>,
    taken: Option<model::Snapshot>,
    taken_png: Option<Vec<u8>>,
    /// Where snapshots go as files, when the host has a place for them.
    snapshot_files: Option<SnapshotFiles>,
    offline_updates: Arc<Mutex<Vec<offline::Update>>>,
    size: Size,
    scale: f32,
    /// The instant of a host millisecond, which the map's clock counts from.
    epoch: (Instant, f64),
}

/// Where the style is: loading, or loaded and its base JSON on its way, or
/// loaded with its base known, which content needs.
enum StyleState {
    Loading,
    Fetching(Completion<String>),
    Loaded(Base),
}

/// A pointer down on the map that hasn't moved.
struct Press {
    id: u32,
    /// Where it went down.
    at: ScreenCoordinate,
    /// When it went down, in the host's milliseconds.
    since: f64,
    /// A finger or a pen, which a long press is made with.
    touch: bool,
    /// The secondary mouse button, whose click opens a context menu.
    secondary: bool,
    /// Whether it has been held long enough to be a long press.
    long: bool,
}

/// A click whose features the session finds: first those the content's
/// layers drew there, then the expansion zoom of each cluster among them.
struct Asked {
    event: Event,
    click: Click,
    query: Option<Completion<Vec<mln_engine::tile::feature::Feature>>>,
    zooms: Vec<(usize, Completion<u8>)>,
}

impl Engine {
    /// A map of `viewport` at `now_ms` on the host's clock, as `inputs`
    /// declares it, rendering into `target`. A session that the `driver`
    /// names the host's thread renders only in [`frame`](Self::frame).
    ///
    /// # Errors
    ///
    /// Why the runtime, the map or the session couldn't be made.
    pub fn new(
        viewport: Viewport,
        now_ms: f64,
        inputs: Inputs,
        target: RenderTarget,
        driver: Driver,
    ) -> Result<Engine, String> {
        let fail = |e: mln_runtime::Error| format!("maplibre: {}", e.message);
        let (runtime, cache_failure) = shared::runtime()?;
        let events = Arc::new(Mutex::new(Vec::new()));
        let offline_updates = Arc::new(Mutex::new(Vec::new()));
        let Viewport { size, scale } = viewport;
        let options = MapOptions {
            map: mln_engine::map::MapOptions {
                size,
                pixel_ratio: scale,
                map_mode: MapMode::Continuous,
                ..Default::default()
            },
            event_mask: EventMask::ALL_MAP_EVENTS,
            ..Default::default()
        };
        let (map, created) = runtime.create_map(options).map_err(fail)?;
        // The map's events go to this engine from before it loads its style.
        shared::follow(map.id(), events.clone(), offline_updates.clone());
        requests::set(map.id(), inputs.options.transform_request.as_deref().unwrap_or_default());
        // The map has a snapshot once its thread made it, which takes moments.
        created.wait().map_err(fail)?;
        load_style(&map, &inputs).map_err(fail)?;
        let jump = CameraUpdate { camera: camera_options(&everything(&inputs.camera)), ..Default::default() };
        // The map's snapshot below is its state after the commands that ran,
        // so the jump runs first, else the first camera at rest is the map's
        // default one, which the app never set.
        let _jumped = map.update_camera(jump).map_err(fail)?.wait();
        let hosts = matches!(driver, Driver::CallerThread);
        // A host draws a shared image only once the session's GPU work on it
        // completed; on the host's own device, the queue's order suffices.
        let shares_frames = matches!(target, RenderTarget::Exported { .. });
        let producer = if shares_frames { SyncKind::CpuComplete } else { SyncKind::QueueOrder };
        let attach = AttachOptions { driver, producer_sync_kinds: SyncKinds::of(&[producer]), ..Default::default() };
        let (session, _attached) = map.attach(target, attach).map_err(fail)?;
        let driver = if hosts { Some(session.take_driver_work().map_err(fail)?) } else { None };
        let snapshot = map.snapshot().map_err(fail)?;
        let regions = Regions::new(&runtime);
        let mut engine = Engine {
            session,
            driver,
            gestures: GestureRecognizer::new(map.clone()),
            map,
            runtime,
            drawn: false,
            drawn_view: None,
            drawn_update: 0,
            demands: 0,
            events,
            snapshot,
            scroll_zoom: true,
            pointers: 0,
            presses: Vec::new(),
            secondary: Vec::new(),
            clicks: Vec::new(),
            asked: Vec::new(),
            fit: None,
            rest: inputs.camera,
            applied: inputs,
            style: StyleState::Loading,
            held: Content::default(),
            content_changed: true,
            sent: Vec::new(),
            sources: None,
            loaded: false,
            load_pending: false,
            animating: false,
            shares_frames,
            newest: None,
            click: None,
            contextmenu: None,
            error: cache_failure,
            refusal: None,
            attribution: String::new(),
            bounds: None,
            bounds_of: None,
            bounding: None,
            regions,
            snapshot_asked: None,
            snapshotter: None,
            taken: None,
            taken_png: None,
            snapshot_files: None,
            offline_updates,
            size,
            scale,
            epoch: (Instant::now(), now_ms),
        };
        engine.apply_options(&engine.applied.options.clone());
        Ok(engine)
    }

    /// Whether the target holds a frame of its size.
    #[must_use]
    pub fn has_frame(&self) -> bool {
        self.drawn
    }

    /// The view that the last frame shows, which markers are placed for.
    #[must_use]
    pub fn drawn_view(&self) -> Option<&MapView> {
        self.drawn_view.as_ref()
    }

    /// Whether the app lets the person move the map.
    #[must_use]
    pub fn interactive(&self) -> bool {
        self.applied.options.interactive()
    }

    /// The content's images changed, as one the host decoded arrived.
    pub fn images_changed(&mut self) {
        self.content_changed = true;
    }

    /// Reports `message` to the app, as a failure of its own doing that the
    /// map survives.
    pub fn report(&mut self, message: String) {
        self.error = Some(message);
    }

    /// The last failure that the host should refuse the map for.
    pub fn take_refusal(&mut self) -> Option<String> {
        self.refusal.take()
    }

    /// Calls `waker` from the runtime's thread whenever a map or offline event
    /// arrives, so a resting host knows to run another frame.
    pub fn set_waker(&mut self, waker: Option<Arc<dyn Fn() + Send + Sync>>) {
        shared::set_waker(self.map.id(), waker);
    }

    /// Takes the arguments that changed since the map last took them. A
    /// camera argument moves only what it names, from wherever the person
    /// left the map.
    pub fn apply_inputs(&mut self, inputs: &Inputs) {
        if inputs.style != self.applied.style {
            self.set_style(inputs);
        }
        let (old, new) = (self.applied.camera, inputs.camera);
        let change = CameraChange {
            center: (new.center != old.center).then_some(new.center),
            zoom: (new.zoom != old.zoom).then_some(new.zoom),
            bearing: (new.bearing != old.bearing).then_some(new.bearing),
            pitch: (new.pitch != old.pitch).then_some(new.pitch),
            padding: None,
            around: None,
        };
        if change != CameraChange::default() {
            self.animate(CameraUpdateMode::Jump, camera_options(&change), None);
        }
        if inputs.content != self.applied.content {
            self.content_changed = true;
        }
        if inputs.options != self.applied.options {
            self.apply_options(&inputs.options);
        }
        if inputs.options.transform_request != self.applied.options.transform_request {
            requests::set(self.map.id(), inputs.options.transform_request.as_deref().unwrap_or_default());
        }
        self.applied = inputs.clone();
    }

    fn set_style(&mut self, inputs: &Inputs) {
        if let Err(e) = load_style(&self.map, inputs) {
            self.error = Some(format!("maplibre: style: {}", e.message));
        }
        self.style = StyleState::Loading;
    }

    fn apply_options(&mut self, options: &Options) {
        let [[west, south], [east, north]] = options.max_bounds.unwrap_or([[-180.0, -90.0], [180.0, 90.0]]);
        let bounds = match (LatLng::new(south, west), LatLng::new(north, east)) {
            (Ok(a), Ok(b)) => LatLngBounds::hull(a, b),
            _ => LatLngBounds::world(),
        };
        let limits = BoundOptions {
            bounds: Some(bounds),
            min_zoom: Some(options.min_zoom.unwrap_or(0.0)),
            max_zoom: Some(options.max_zoom.unwrap_or(22.0)),
            min_pitch: Some(options.min_pitch.unwrap_or(0.0)),
            max_pitch: Some(options.max_pitch.unwrap_or(60.0)),
        };
        if let Err(e) = self.map.set_bounds(limits) {
            self.error = Some(format!("maplibre: options: {}", e.message));
        }
        let mut gestures = GestureOptions::default();
        gestures.bearing.enabled = options.drag_rotate != Some(false);
        gestures.pitch.enabled = options.pitch_with_rotate != Some(false) && options.touch_pitch != Some(false);
        if let Err(e) = self.gestures.set_options(gestures) {
            self.error = Some(format!("maplibre: options: {e}"));
        }
        self.scroll_zoom = options.scroll_zoom != Some(false);
    }

    /// Counts the pointers down on the map, and follows those that stay in
    /// place, for long presses and clicks while gestures don't move the map
    /// and so report none. Returns whether it found a click. The host hands
    /// the same pointers to [`gesture`](Self::gesture) too, while the map is
    /// interactive.
    pub fn pointer(&mut self, pointer: &Pointer) -> bool {
        let Pointer { id, phase, x, y, touch, secondary, at_ms } = *pointer;
        match phase {
            Phase::Down => self.pointers += 1,
            Phase::Up | Phase::Cancel => self.pointers = self.pointers.saturating_sub(1),
            Phase::Move => {}
        }
        if phase == Phase::Down {
            self.secondary.retain(|other| *other != id);
            if secondary {
                self.secondary.push(id);
            }
        }
        let interactive = self.interactive();
        let point = ScreenCoordinate::new(x, y);
        let index = self.presses.iter().position(|press| press.id == id);
        match (phase, index) {
            (Phase::Down, _) => self.presses.push(Press { id, at: point, since: at_ms, touch, secondary, long: false }),
            (Phase::Move, Some(index)) => {
                let press = &self.presses[index];
                if (press.at.x - point.x).hypot(press.at.y - point.y) > CLICK_TOLERANCE {
                    self.presses.remove(index);
                }
            }
            (Phase::Up, Some(index)) => {
                let press = self.presses.remove(index);
                let still = (press.at.x - point.x).hypot(press.at.y - point.y) <= CLICK_TOLERANCE;
                if still && !press.long && !interactive {
                    self.clicks.push((point, if press.secondary { Event::Contextmenu } else { Event::Click }));
                    return true;
                }
            }
            (Phase::Cancel, Some(index)) => {
                self.presses.remove(index);
            }
            _ => {}
        }
        false
    }

    /// The pointers are gone, as when the map lost focus.
    pub fn blur(&mut self) {
        self.pointers = 0;
        self.presses.clear();
    }

    /// Whether a pointer is down on the map.
    #[must_use]
    pub fn pressed(&self) -> bool {
        self.pointers > 0
    }

    /// Hands `input` at `at_ms` to the gestures, which move the map from its
    /// latest snapshot. Returns whether they did anything.
    pub fn gesture(&mut self, mut input: Input, at_ms: f64) -> bool {
        if let Input::Delta { zoom, .. } = &mut input
            && !self.scroll_zoom
        {
            *zoom = 0.0;
        }
        self.set_frame_time(at_ms);
        self.gestures.handle(input, at_ms)
    }

    /// Turns a touch held still, alone, into a context menu, while gestures
    /// don't move the map; the recognizer finds long presses otherwise.
    fn long_press(&mut self, now_ms: f64) {
        if !self.interactive()
            && let [press] = self.presses.as_mut_slice()
            && press.touch
            && !press.long
            && now_ms - press.since >= LONG_PRESS_MS
        {
            press.long = true;
            self.clicks.push((press.at, Event::Contextmenu));
        }
    }

    /// Runs `command`, posted at `at_ms` on the host's clock, where an
    /// animation it starts begins.
    pub fn command(&mut self, command: Command, at_ms: f64) {
        self.set_frame_time(at_ms);
        match command {
            Command::JumpTo(change) => self.animate(CameraUpdateMode::Jump, self.around(&change), None),
            Command::EaseTo(animation) => {
                self.animate(CameraUpdateMode::Ease, self.around(&animation.camera), animation.duration);
            }
            // As GL JS's, a flight doesn't zoom around a place.
            Command::FlyTo(animation) => {
                self.animate(CameraUpdateMode::Fly, camera_options(&animation.camera), animation.duration);
            }
            Command::FitBounds { bounds, padding, duration } => {
                if let Err(e) = self.fit_bounds(bounds, padding.unwrap_or_default(), duration) {
                    self.error = Some(format!("maplibre: fitBounds: {}", e.message));
                }
            }
            Command::SetStyle { style } => {
                let mut inputs = self.applied.clone();
                inputs.style = style;
                self.set_style(&inputs);
                self.applied.style = inputs.style;
            }
            Command::DownloadRegion { name, bounds, min_zoom, max_zoom } => {
                let style = (!self.applied.style_is_document()).then(|| self.applied.style.clone());
                let downloaded = self.regions.download(
                    &self.runtime,
                    style.as_deref(),
                    self.scale,
                    name,
                    bounds,
                    [min_zoom, max_zoom],
                );
                if let Err(e) = downloaded {
                    self.error = Some(format!("maplibre: downloadRegion: {e}"));
                }
            }
            Command::PauseRegion { name } => {
                if let Err(e) = self.regions.pause(&self.runtime, &name) {
                    self.error = Some(format!("maplibre: pauseRegion: {e}"));
                }
            }
            Command::RefreshRegion { name } => {
                if let Err(e) = self.regions.refresh(&self.runtime, &name) {
                    self.error = Some(format!("maplibre: refreshRegion: {e}"));
                }
            }
            Command::DeleteRegion { name } => {
                if let Err(e) = self.regions.delete(&self.runtime, &name) {
                    self.error = Some(format!("maplibre: deleteRegion: {e}"));
                }
            }
            Command::Snapshot { width, height, pixel_ratio } => {
                let size = Size::new(width.unwrap_or(self.size.width), height.unwrap_or(self.size.height));
                let ratio = pixel_ratio.unwrap_or(self.scale);
                let sides = 1..=SNAPSHOT_SIDE;
                if sides.contains(&size.width) && sides.contains(&size.height) && ratio > 0.0 && ratio <= 4.0 {
                    self.snapshot_asked = Some((size, ratio));
                } else {
                    self.error = Some(format!(
                        "maplibre: snapshot: its width and height are 1 to {SNAPSHOT_SIDE} points, and its pixelRatio more than 0 and at most 4"
                    ));
                }
            }
        }
    }

    /// The PNG of the last snapshot, at its full size.
    #[must_use]
    pub fn snapshot_png(&self) -> Option<&[u8]> {
        self.taken_png.as_deref()
    }

    /// Has the map's snapshots go to the app as PNG files in `files`, which
    /// the record names by their URLs, instead of as `data:` URLs, which are
    /// at most 1 MiB. Files older than a day go then.
    pub fn set_snapshot_files(&mut self, files: Option<SnapshotFiles>) {
        if let Some(files) = &files {
            files.clear_old();
        }
        self.snapshot_files = files;
    }

    /// Starts the snapshot the app asked for, of the map as it shows, with
    /// the content's images decoded so far.
    fn start_snapshot(&mut self, decoded: &HashMap<String, PremultipliedImage>, events: &mut Vec<Event>) {
        let Some((size, pixel_ratio)) = self.snapshot_asked else { return };
        self.snapshot_asked = None;
        let scene = Scene {
            style: &self.applied.style,
            style_is_document: self.applied.style_is_document(),
            camera: CameraOptions::from(self.snapshot.view.camera),
            content: &self.applied.content,
            images: decoded,
            size,
            pixel_ratio,
            files: self.snapshot_files.as_ref(),
        };
        match Snapshotter::start(&self.runtime, &scene) {
            Ok(snapshotter) => self.snapshotter = Some(snapshotter),
            Err(e) => {
                self.error = Some(format!("maplibre: snapshot: {e}"));
                events.push(Event::Error);
            }
        }
    }

    /// Moves the snapshot on, and posts it once taken. The record has it
    /// until the next event, so that it doesn't go with every record after.
    fn poll_snapshot(&mut self, events: &mut Vec<Event>) {
        let before = events.len();
        if let Some(result) = self.snapshotter.as_mut().and_then(Snapshotter::poll) {
            self.snapshotter = None;
            match result {
                Ok(taken) => {
                    self.taken = Some(taken.record);
                    self.taken_png = Some(taken.png);
                    events.push(Event::Snapshot);
                    return;
                }
                Err(e) => {
                    self.error = Some(format!("maplibre: snapshot: {e}"));
                    events.push(Event::Error);
                }
            }
        }
        if events.len() > before || events.iter().any(|event| *event != Event::Snapshot) {
            self.taken = None;
        }
    }

    /// The camera `change` asks for, zooming and turning about the point
    /// where its `around` place is now.
    fn around(&self, change: &CameraChange) -> CameraOptions {
        let mut camera = camera_options(change);
        if let Some([longitude, latitude]) = change.around
            && let Ok(place) = LatLng::new(latitude, longitude)
            && let Ok(projection) = MapProjection::from_view(&self.snapshot.view)
        {
            camera.anchor = Some(projection.pixel_for_lat_lng(&place));
        }
        camera
    }

    fn animate(&mut self, mode: CameraUpdateMode, camera: CameraOptions, duration_ms: Option<f64>) {
        let update = CameraUpdate { mode, camera, animation: animation_options(duration_ms), ..Default::default() };
        if let Err(e) = self.map.update_camera(update) {
            self.error = Some(format!("maplibre: camera: {}", e.message));
        }
    }

    /// Moves the map to show `bounds` with `padding` points to spare inside
    /// the map's own padding, which it keeps, as GL JS's `fitBounds` does.
    fn fit_bounds(
        &mut self,
        bounds: [[f64; 2]; 2],
        padding: Padding,
        duration: Option<f64>,
    ) -> Result<(), mln_runtime::Error> {
        let [[west, south], [east, north]] = bounds;
        let [top, left, bottom, right] = padding.edges();
        let bounds = LatLngBounds::hull(LatLng::new(south, west)?, LatLng::new(north, east)?);
        let fit = CameraFitOptions {
            margin: EdgeInsets::new(top, left, bottom, right),
            padding: None,
            bearing: None,
            pitch: None,
            max_zoom: None,
        };
        let mode = if duration == Some(0.0) { CameraUpdateMode::Jump } else { CameraUpdateMode::Ease };
        let update = CameraFitUpdate { mode, fit, animation: animation_options(duration) };
        self.fit = Some(self.map.fit_camera(CameraFitArea::Bounds(bounds), update)?);
        Ok(())
    }

    /// Runs the gestures and the map for a frame at `now_ms` on the host's
    /// clock, with the content's images decoded so far by their paths,
    /// services the render session the host drives, and returns whether the
    /// map wants another frame. The events the app listens for go to
    /// `events`.
    pub fn frame(
        &mut self,
        now_ms: f64,
        decoded: &HashMap<String, PremultipliedImage>,
        events: &mut Vec<Event>,
    ) -> bool {
        self.set_frame_time(now_ms);
        self.refresh();
        // A tick due later, for a long press or the end of deltas, needs
        // frames until then too.
        self.animating = self.gestures.tick(now_ms).is_some();
        self.long_press(now_ms);
        let mut clicks = std::mem::take(&mut self.clicks);
        for gesture in self.gestures.take_events() {
            match gesture {
                GestureEvent::Tap { id, position } if self.secondary.contains(&id) => {
                    clicks.push((position, Event::Contextmenu));
                }
                GestureEvent::Tap { position, .. } => clicks.push((position, Event::Click)),
                GestureEvent::LongPress { position, .. } => clicks.push((position, Event::Contextmenu)),
                _ => {}
            }
        }
        for (position, event) in clicks {
            self.ask(position, event);
        }
        self.map_events(events);
        self.poll(events);
        let updates =
            std::mem::take(&mut *self.offline_updates.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for update in updates {
            self.regions.update(update);
        }
        for failure in self.regions.poll(&self.runtime, now_ms, events) {
            self.error = Some(format!("maplibre: {failure}"));
            events.push(Event::Error);
        }
        self.apply_content(decoded);
        self.start_snapshot(decoded, events);
        self.render();
        self.refresh();
        let resting =
            !self.animating && !self.snapshot.transition_in_progress && self.pointers == 0 && self.fit.is_none();
        if resting && self.bounding.is_none() {
            let camera = self.camera();
            if camera != self.rest || self.bounds_of != Some(camera) {
                self.ask_bounds(camera, events);
            }
        }
        self.poll_bounds(events);
        // The load waits for the sources' attribution, which its record has.
        if self.snapshot.fully_loaded && !self.loaded {
            self.loaded = true;
            self.load_pending = true;
            self.ask_sources();
        }
        if self.load_pending && self.sources.is_none() {
            self.load_pending = false;
            events.push(Event::Load);
        }
        let waiting = self.map.applied_sequence() < self.map.sent_sequence()
            || self.snapshot.update_generation > self.drawn_update
            || !self.snapshot.fully_loaded
            || !self.sent.is_empty()
            || !self.asked.is_empty()
            || self.sources.is_some()
            || self.bounding.is_some()
            || self.regions.busy()
            || self.snapshot_asked.is_some()
            || self.snapshotter.is_some()
            || !matches!(self.style, StyleState::Loaded(_));
        self.poll_snapshot(events);
        waiting || !resting
    }

    /// Demands a frame of what changed, services the session, which renders
    /// it here, and gives the frame straight back: the surface's draw goes to
    /// the queue after the session's frame, and the session renders the next
    /// one only on a later service. A session whose images the host draws
    /// keeps the newest frame for it instead.
    fn render(&mut self) {
        self.demands += 1;
        let _ = self.session.demand_frame(FrameDemand::new(DemandMode::IfChanged, self.demands));
        if let Some(driver) = &self.driver
            && let Err(e) = driver.service()
        {
            self.refusal = Some(format!("maplibre: {}", e.message));
        }
        for result in self.session.drain_frame_results().unwrap_or_default() {
            if result.disposition == FrameDisposition::Rendered {
                self.drawn = true;
                self.drawn_view = result.view;
                self.drawn_update = result.map_update_generation;
            }
        }
        while let Ok(Some(frame)) = self.session.acquire_frame() {
            if self.shares_frames {
                // An older frame the host never took goes back as it drops.
                self.newest = Some(frame);
            } else {
                let _ = frame.release(ConsumerSync::of(GpuSync::of(SyncKind::QueueOrder)));
            }
        }
    }

    /// The newest frame of a session that renders into images it shares, for
    /// the host to draw: it holds the frame until its own GPU work on it
    /// completed, and drops it then, which gives it back.
    pub fn take_frame(&mut self) -> Option<AcquiredFrame> {
        self.newest.take()
    }

    /// Asks the session for the features the content's layers drew at
    /// `point`, topmost first.
    fn ask(&mut self, point: ScreenCoordinate, event: Event) {
        let Ok(projection) = MapProjection::from_view(&self.snapshot.view) else { return };
        let Ok(lat_lng) = projection.lat_lng_for_pixel(&point, WrapMode::Wrapped) else { return };
        let click = Click {
            lng_lat: LngLat { lng: lat_lng.longitude(), lat: lat_lng.latitude() },
            point: Point { x: point.x, y: point.y },
            features: Vec::new(),
        };
        let query = if self.held.layers.is_empty() {
            None
        } else {
            let pad = self.held.hit_padding;
            let geometry = if pad > 0.0 {
                RenderedQueryGeometry::Box {
                    min: ScreenCoordinate::new(point.x - pad, point.y - pad),
                    max: ScreenCoordinate::new(point.x + pad, point.y + pad),
                }
            } else {
                RenderedQueryGeometry::Point(point)
            };
            let options = RenderedQueryOptions {
                layer_ids: Some(self.held.layers.iter().map(|layer| layer.id.clone()).collect()),
                filter: None,
            };
            Some(self.session.query_rendered_features(geometry, options).unwrap_or_else(|e| Completion::ready(Err(e))))
        };
        self.asked.push(Asked { event, click, query, zooms: Vec::new() });
    }

    fn map_events(&mut self, events: &mut Vec<Event>) {
        let drained = std::mem::take(&mut *self.events.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for event in drained {
            match event {
                // A new style holds none of the content. Its base comes from
                // the map, after the commands sent before, so a style loaded
                // before a newer one was set reads the newer one, or fails
                // while that loads.
                MapEvent::StyleLoaded => match self.map.loaded_style_json() {
                    Ok(base) => self.style = StyleState::Fetching(base),
                    Err(e) => self.error = Some(format!("maplibre: style: {}", e.message)),
                },
                // A tiled source knows its attribution once its TileJSON has loaded.
                MapEvent::Idle => self.ask_sources(),
                // A style that fails to load is the network's or the server's
                // doing, so the app hears of it and the canvas isn't refused.
                MapEvent::LoadingFailed(error) => {
                    self.error = Some(format!("maplibre: {error:?}"));
                    events.push(Event::Error);
                }
                MapEvent::RenderError(error) => self.fail(format!("maplibre: {}", error.message), events),
                _ => {}
            }
        }
    }

    /// Asks for what the map shows from `camera`, where it came to rest.
    fn ask_bounds(&mut self, camera: Camera, events: &mut Vec<Event>) {
        match self.map.lat_lng_bounds_for_camera(CameraOptions::from(self.snapshot.view.camera)) {
            Ok(bounds) => self.bounding = Some((camera, bounds)),
            Err(_) => self.rest_at(camera, None, events),
        }
    }

    fn poll_bounds(&mut self, events: &mut Vec<Event>) {
        if let Some((camera, bounds)) = self.bounding.take_if(|(_, bounds)| bounds.is_complete()) {
            let bounds = bounds.wait().ok().map(|b| [[b.west(), b.south()], [b.east(), b.north()]]);
            self.rest_at(camera, bounds, events);
        }
    }

    /// Records `camera` at rest, with what the map shows from it, and posts
    /// `moveend` if it moved.
    fn rest_at(&mut self, camera: Camera, bounds: Option<[[f64; 2]; 2]>, events: &mut Vec<Event>) {
        self.bounds = bounds;
        self.bounds_of = Some(camera);
        if camera != self.rest {
            self.rest = camera;
            events.push(Event::Moveend);
        }
    }

    fn ask_sources(&mut self) {
        if self.sources.is_none() {
            self.sources = self.map.style_sources().ok();
        }
    }

    /// Takes in what the map and the session finished since the last frame.
    fn poll(&mut self, events: &mut Vec<Event>) {
        if let StyleState::Fetching(base) = &self.style
            && base.is_complete()
        {
            let StyleState::Fetching(base) = std::mem::replace(&mut self.style, StyleState::Loading) else {
                unreachable!()
            };
            if let Ok(json) = base.wait() {
                self.style = StyleState::Loaded(Base::parse(&json));
                self.held = Content::default();
                self.content_changed = true;
                self.ask_sources();
            }
        }
        let (done, waiting): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.sent).into_iter().partition(|sent| sent.completion.is_complete());
        self.sent = waiting;
        for sent in done {
            let Err(error) = sent.completion.wait() else { continue };
            sent.undo.apply(&mut self.held, &error);
            let message = format!("maplibre: {}: {}", sent.what, error.message);
            if error.kind == ErrorKind::Unsupported {
                // What the engine doesn't draw, which another engine may: the
                // app hears of it, and the canvas isn't refused.
                self.error = Some(message);
                events.push(Event::Error);
            } else {
                self.fail(message, events);
            }
        }
        if self.sources.as_ref().is_some_and(Completion::is_complete)
            && let Some(Ok(sources)) = self.sources.take().map(Completion::wait)
        {
            let html: Vec<&str> = sources.iter().filter_map(|source| source.attribution.as_deref()).collect();
            self.attribution = model::attribution_text(html);
        }
        if let Some(fit) = self.fit.take_if(|fit| fit.is_complete())
            && let Err(e) = fit.wait()
        {
            self.error = Some(format!("maplibre: fitBounds: {}", e.message));
        }
        self.poll_clicks(events);
    }

    fn poll_clicks(&mut self, events: &mut Vec<Event>) {
        for asked in &mut self.asked {
            if asked.query.as_ref().is_some_and(Completion::is_complete)
                && let Some(query) = asked.query.take()
            {
                let found = query.wait().unwrap_or_default();
                asked.click.features = found.iter().map(feature).collect();
                for (index, found) in found.iter().enumerate() {
                    let feature = &asked.click.features[index];
                    if feature.properties.get("cluster") != Some(&Json::Bool(true)) {
                        continue;
                    }
                    let Some(id) = feature.properties.get("cluster_id").and_then(Json::as_u64) else { continue };
                    if let Ok(zoom) = self.session.cluster_expansion_zoom(found.source.clone(), id as u32) {
                        asked.zooms.push((index, zoom));
                    }
                }
            }
        }
        let (done, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.asked)
            .into_iter()
            .partition(|asked| asked.query.is_none() && asked.zooms.iter().all(|(_, zoom)| zoom.is_complete()));
        self.asked = waiting;
        for mut asked in done {
            for (index, zoom) in asked.zooms {
                asked.click.features[index].cluster_expansion_zoom = zoom.wait().ok().map(f64::from);
            }
            match asked.event {
                Event::Contextmenu => self.contextmenu = Some(asked.click),
                _ => self.click = Some(asked.click),
            }
            events.push(asked.event);
        }
    }

    fn apply_content(&mut self, decoded: &HashMap<String, PremultipliedImage>) {
        let StyleState::Loaded(base) = &self.style else { return };
        if !self.content_changed {
            return;
        }
        self.content_changed = false;
        let (held, sent) = content::apply(&self.map, base, &self.held, &self.applied.content, decoded);
        self.held = held;
        self.sent.extend(sent);
    }

    /// Reports a failure that is the app's or the engine's, which the host
    /// also refuses the map for, so that it reports it.
    fn fail(&mut self, message: String, events: &mut Vec<Event>) {
        self.error = Some(message.clone());
        self.refusal = Some(message);
        events.push(Event::Error);
    }

    /// Gives a session that renders into the host's textures new ones for
    /// `viewport`, which resizes the map too. The target holds no frame until
    /// the next one renders.
    ///
    /// # Errors
    ///
    /// Why the session didn't take the textures.
    pub fn set_ring(&mut self, viewport: Viewport, ring: BorrowedRing) -> Result<(), String> {
        // The next frames show the new textures once the session took them.
        let _taken = self.session.set_ring(viewport.size, ring).map_err(|e| format!("maplibre: {}", e.message))?;
        self.drawn = false;
        self.size = viewport.size;
        self.scale = viewport.scale;
        Ok(())
    }

    /// Resizes a session that renders into a surface or its own textures,
    /// and the map with it, to `viewport`.
    ///
    /// # Errors
    ///
    /// Why the session didn't resize.
    pub fn resize(&mut self, viewport: Viewport) -> Result<(), String> {
        if viewport == (Viewport { size: self.size, scale: self.scale }) {
            return Ok(());
        }
        let extent = LogicalExtent::new(viewport.size, f64::from(viewport.scale));
        let _resized = self.session.resize(extent).map_err(|e| format!("maplibre: {}", e.message))?;
        self.size = viewport.size;
        self.scale = viewport.scale;
        Ok(())
    }

    /// The viewport the map has.
    #[must_use]
    pub fn viewport(&self) -> Viewport {
        Viewport { size: self.size, scale: self.scale }
    }

    fn refresh(&mut self) {
        if let Ok(snapshot) = self.map.snapshot() {
            self.snapshot = snapshot;
        }
    }

    /// Has the map's animations sample the host's clock at `at_ms`.
    fn set_frame_time(&self, at_ms: f64) {
        let at = self.map_time(at_ms);
        let _ = self.map.with_core(move |core| core.set_frame_time(Some(at)));
    }

    /// The instant of a host millisecond.
    fn map_time(&self, at_ms: f64) -> Instant {
        let since = at_ms - self.epoch.1;
        let shift = Duration::from_secs_f64(since.abs() / 1000.0);
        if since >= 0.0 { self.epoch.0 + shift } else { self.epoch.0.checked_sub(shift).unwrap_or(self.epoch.0) }
    }

    fn camera(&self) -> Camera {
        let options = CameraOptions::from(self.snapshot.view.camera);
        let center = options.center.unwrap_or_default();
        Camera {
            center: [center.longitude(), center.latitude()],
            zoom: options.zoom.unwrap_or_default(),
            bearing: options.bearing.unwrap_or_default(),
            pitch: options.pitch.unwrap_or_default(),
        }
    }

    #[must_use]
    pub fn record(&self) -> Record {
        // The camera at rest, so the record changes when something happens
        // and not every frame of a gesture.
        Record {
            camera: self.rest,
            bounds: if self.bounds_of == Some(self.rest) { self.bounds } else { None },
            loaded: self.loaded && self.snapshot.fully_loaded,
            click: self.click.clone(),
            contextmenu: self.contextmenu.clone(),
            failure: self.error.clone(),
            attribution: self.attribution.clone(),
            regions: self.regions.record(),
            snapshot: self.taken.clone(),
        }
    }
}

impl Drop for Engine {
    /// Stops the session here, since it renders only while this thread
    /// services it, and lets go of the map.
    fn drop(&mut self) {
        self.newest = None;
        let _ = self.session.abandon();
        let _ = self.session.release();
        shared::forget(self.map.id());
        requests::forget(self.map.id());
        let _ = self.map.release();
    }
}

fn feature(feature: &mln_engine::tile::feature::Feature) -> model::Feature {
    use mln_style::feature::{Identifier, Value as FeatureValue};
    let properties = match mln_style::conversion::value_to_json(&FeatureValue::Object(feature.properties.clone())) {
        Json::Object(properties) => properties,
        _ => serde_json::Map::new(),
    };
    let id = match &feature.id {
        Identifier::Null => Json::Null,
        Identifier::Uint(id) => Json::from(*id),
        Identifier::Int(id) => Json::from(*id),
        Identifier::Double(id) => Json::from(*id),
        Identifier::String(id) => Json::from(id.clone()),
    };
    model::Feature {
        id,
        layer: feature.layer.clone(),
        source: feature.source.clone(),
        source_layer: feature.source_layer.clone(),
        properties,
        cluster_expansion_zoom: None,
    }
}

fn load_style(map: &mln_runtime::Map, inputs: &Inputs) -> Result<(), mln_runtime::Error> {
    let loading = if inputs.style_is_document() {
        map.set_style_json(inputs.style.clone())?
    } else {
        map.set_style_url(inputs.style.clone())?
    };
    // The style's load reports through the map's events.
    drop(loading);
    Ok(())
}

fn everything(camera: &Camera) -> CameraChange {
    CameraChange {
        center: Some(camera.center),
        zoom: Some(camera.zoom),
        bearing: Some(camera.bearing),
        pitch: Some(camera.pitch),
        padding: None,
        around: None,
    }
}

fn camera_options(change: &CameraChange) -> CameraOptions {
    CameraOptions {
        center: change.center.and_then(|[longitude, latitude]| LatLng::new(latitude, longitude).ok()),
        zoom: change.zoom,
        bearing: change.bearing,
        pitch: change.pitch,
        padding: change.padding.map(|padding| {
            let [top, left, bottom, right] = padding.edges();
            EdgeInsets::new(top, left, bottom, right)
        }),
        ..CameraOptions::default()
    }
}

fn animation_options(duration_ms: Option<f64>) -> AnimationOptions {
    AnimationOptions {
        duration: duration_ms.map(|ms| Duration::from_secs_f64(ms.max(0.0) / 1000.0)),
        ..AnimationOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use mln_runtime::Driver;

    use super::*;
    use crate::model::RegionState;

    const ZURICH: [f64; 2] = [8.54, 47.37];

    /// A map of a plain style, 400 by 300 points, at zoom 10 over Zürich,
    /// rendering offscreen.
    fn engine() -> Engine {
        let style = r#"{"version":8,"sources":{},"layers":[{"id":"bg","type":"background"}]}"#;
        engine_of(style, Options::default())
    }

    fn engine_of(style: &str, options: Options) -> Engine {
        let inputs = Inputs {
            style: style.to_owned(),
            camera: Camera { center: ZURICH, zoom: 10.0, bearing: 0.0, pitch: 0.0 },
            content: Content::default(),
            options,
            events: Vec::new(),
        };
        let size = Size::new(400, 300);
        let target = RenderTarget::Offscreen { size, device: None };
        Engine::new(Viewport { size, scale: 1.0 }, 0.0, inputs, target, Driver::CallerThread)
            .unwrap_or_else(|e| panic!("{e}"))
    }

    /// Runs frames until `done` holds of the record, and returns it.
    fn until(engine: &mut Engine, now_ms: &mut f64, done: impl Fn(&Record) -> bool) -> Record {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            *now_ms += 16.0;
            engine.frame(*now_ms, &HashMap::new(), &mut Vec::new());
            let record = engine.record();
            if done(&record) {
                return record;
            }
            assert!(Instant::now() < deadline, "the map never got there: {record:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_new_map_is_at_the_apps_camera_before_its_first_frame() {
        let camera = engine().camera();
        let off = (camera.center[0] - ZURICH[0]).abs() + (camera.center[1] - ZURICH[1]).abs();
        assert!(off < 1e-9 && camera.zoom == 10.0, "{camera:?}");
    }

    #[test]
    fn the_record_has_what_the_map_shows_from_the_camera_at_rest() {
        let mut engine = engine();
        let mut now = 0.0;
        let record = until(&mut engine, &mut now, |record| record.bounds.is_some());
        let [[west, south], [east, north]] = record.bounds.unwrap_or_default();
        // 400 points of a world 512 × 2¹⁰ points wide.
        let width = 400.0 / (512.0 * 1024.0) * 360.0;
        assert!(((east - west) - width).abs() < 1e-6, "{west} to {east}");
        assert!((west + east) / 2.0 - ZURICH[0] < 1e-6 && south < ZURICH[1] && ZURICH[1] < north);

        engine.command(Command::parse(r#"{"command":"jumpTo","zoom":11}"#).unwrap_or_else(|e| panic!("{e}")), now);
        let record = until(&mut engine, &mut now, |record| record.camera.zoom == 11.0 && record.bounds.is_some());
        let [[west, _], [east, _]] = record.bounds.unwrap_or_default();
        assert!(((east - west) - width / 2.0).abs() < 1e-6, "{west} to {east}");
    }

    #[test]
    fn a_camera_zooms_around_a_place_that_stays_where_it_is_on_the_screen() {
        let mut engine = engine();
        let mut now = 0.0;
        until(&mut engine, &mut now, |record| record.bounds.is_some());
        let place = [ZURICH[0] + 0.1, ZURICH[1]];
        let ease = format!(r#"{{"command":"easeTo","zoom":12,"around":[{},{}],"duration":0}}"#, place[0], place[1]);
        engine.command(Command::parse(&ease).unwrap_or_else(|e| panic!("{e}")), now);
        let record = until(&mut engine, &mut now, |record| record.camera.zoom == 12.0);
        // Four times the scale leaves a quarter of the way from the place to the center.
        let expected = place[0] + (ZURICH[0] - place[0]) / 4.0;
        assert!((record.camera.center[0] - expected).abs() < 1e-6, "{:?}, not {expected}", record.camera.center);
    }

    /// An HTTP server on a port of its own, which answers each request with
    /// the body `answer` gives for its head, the request line and headers,
    /// on a thread for each connection, until it stops.
    struct Server {
        port: u16,
        heads: std::sync::mpsc::Receiver<Vec<String>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        accepting: Option<std::thread::JoinHandle<()>>,
    }

    impl Server {
        fn new(answer: impl Fn(&[String], u16) -> String + Send + Sync + 'static) -> Server {
            use std::io::{BufRead, BufReader, Write};
            use std::net::TcpListener;
            use std::sync::atomic::{AtomicBool, Ordering};

            let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
            let port = listener.local_addr().map(|address| address.port()).unwrap_or_default();
            listener.set_nonblocking(true).unwrap_or_else(|e| panic!("{e}"));
            let (heard, heads) = std::sync::mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let (stopped, answer) = (stop.clone(), Arc::new(answer));
            let accepting = std::thread::spawn(move || {
                while !stopped.load(Ordering::SeqCst) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    let (answer, heard) = (answer.clone(), heard.clone());
                    // A client may open a connection before it has a request
                    // for it, which mustn't hold up the others.
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let Ok(read) = stream.try_clone() else { return };
                        let head: Vec<String> = BufReader::new(read)
                            .lines()
                            .map_while(Result::ok)
                            .take_while(|line| !line.is_empty())
                            .collect();
                        if head.is_empty() {
                            return;
                        }
                        let body = answer(&head, port);
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = heard.send(head);
                    });
                }
            });
            Server { port, heads, stop, accepting: Some(accepting) }
        }

        /// Stops listening, so that a request to the port fails.
        fn stop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(accepting) = self.accepting.take() {
                let _ = accepting.join();
            }
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[test]
    fn requests_go_where_the_rules_say_with_their_query_and_headers() {
        let server = Server::new(|_, _| r#"{"version":8,"sources":{},"layers":[]}"#.to_owned());
        let options = Options::parse(&format!(
            r#"{{"transformRequest":[{{"prefix":"https://tiles.invalid/","url":"http://127.0.0.1:{}/",
                "query":{{"key":"k"}},"headers":{{"Authorization":"Bearer t"}}}}]}}"#,
            server.port
        ))
        .unwrap_or_else(|e| panic!("{e}"));
        let mut engine = engine_of("https://tiles.invalid/style.json", options);
        let (mut now, deadline) = (0.0, Instant::now() + Duration::from_secs(20));
        let head = loop {
            now += 16.0;
            engine.frame(now, &HashMap::new(), &mut Vec::new());
            if let Ok(head) = server.heads.try_recv() {
                break head;
            }
            assert!(Instant::now() < deadline, "no request came: {:?}", engine.record().failure);
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(head.first().map(String::as_str), Some("GET /style.json?key=k HTTP/1.1"));
        assert!(head.iter().any(|line| line.eq_ignore_ascii_case("authorization: Bearer t")), "{head:?}");
    }

    #[test]
    fn what_a_map_loads_stays_in_the_cache_database_on_disk() {
        let mut server =
            Server::new(|_, _| r#"{"version":8,"sources":{},"layers":[{"id":"bg","type":"background"}]}"#.to_owned());
        let style = format!("http://127.0.0.1:{}/style.json", server.port);
        let mut now = 0.0;
        let mut map = engine_of(&style, Options::default());
        until(&mut map, &mut now, |record| record.loaded);
        // The database's thread writes what the map loaded into the cache, in
        // order with the runtime's offline commands, so this one waits for it.
        let _written = map.runtime.offline().regions().map(Completion::wait);
        drop(map);
        server.stop();
        assert!(crate::cache::tests_file().exists());
        // A second map loads the style from the cache on disk without the server.
        let mut second = engine_of(&style, Options::default());
        let record = until(&mut second, &mut now, |record| record.loaded);
        assert!(record.failure.is_none(), "{:?}", record.failure);
    }

    /// Serves a style of one vector source, whose tiles are empty, at
    /// `/style.json`.
    fn tile_server() -> Server {
        Server::new(|head, port| {
            if head.first().and_then(|line| line.split(' ').nth(1)) == Some("/style.json") {
                format!(
                    r#"{{"version":8,"sources":{{"land":{{"type":"vector","maxzoom":14,
                        "tiles":["http://127.0.0.1:{port}/tiles/{{z}}/{{x}}/{{y}}.pbf"]}}}},
                        "layers":[{{"id":"land","type":"fill","source":"land","source-layer":"land"}}]}}"#
                )
            } else {
                String::new()
            }
        })
    }

    #[test]
    fn a_region_downloads_into_the_apps_database_where_another_map_finds_it() {
        let server = tile_server();
        let style = format!("http://127.0.0.1:{}/style.json", server.port);
        let name = format!("test {}", server.port);
        let region = |record: &Record| record.regions.iter().find(|region| region.name == name).cloned();
        let mut now = 0.0;
        let mut first = engine_of(&style, Options::default());
        let download = format!(
            r#"{{"command":"downloadRegion","name":"{name}","bounds":[[0.5,0.5],[1,1]],"minZoom":0,"maxZoom":1}}"#
        );
        first.command(Command::parse(&download).unwrap_or_else(|e| panic!("{e}")), now);
        let (mut posted, deadline) = (Vec::new(), Instant::now() + Duration::from_secs(20));
        let downloaded = loop {
            now += 16.0;
            first.frame(now, &HashMap::new(), &mut posted);
            let record = first.record();
            if let Some(region) = region(&record).filter(|region| region.state == RegionState::Complete) {
                break region;
            }
            if Instant::now() >= deadline {
                let asked: Vec<String> = server.heads.try_iter().filter_map(|head| head.into_iter().next()).collect();
                panic!("the region never downloaded: {:?}, after the requests {asked:?}", record.regions);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(posted.contains(&Event::Offline));
        // The style and a tile at each of the two zooms.
        assert_eq!((downloaded.completed_resources, downloaded.required_resources), (3, 3));
        assert_eq!((downloaded.min_zoom, downloaded.max_zoom), (0.0, 1.0));
        drop(first);

        let mut second = engine_of(&style, Options::default());
        let found =
            until(&mut second, &mut now, |record| region(record).is_some_and(|r| r.state == RegionState::Complete));
        assert_eq!(region(&found).map(|region| region.bounds), Some([[0.5, 0.5], [1.0, 1.0]]));
        let delete = format!(r#"{{"command":"deleteRegion","name":"{name}"}}"#);
        second.command(Command::parse(&delete).unwrap_or_else(|e| panic!("{e}")), now);
        until(&mut second, &mut now, |record| region(record).is_none());
    }

    #[test]
    fn a_snapshot_shows_the_style_and_content_and_stays_in_the_record_until_the_next_event() {
        let style = r##"{"version":8,"sources":{},"layers":[{"id":"bg","type":"background","paint":{"background-color":"#ff0000"}}]}"##;
        let mut map = engine_of(style, Options::default());
        let mut inputs = map.applied.clone();
        inputs.content = Content::parse(
            r##"{"layers":[{"id":"cover","type":"background","paint":{"background-color":"#00ff00"}}]}"##,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        map.apply_inputs(&inputs);
        let mut now = 0.0;
        until(&mut map, &mut now, |record| record.loaded);
        map.command(
            Command::parse(r#"{"command":"snapshot","width":64,"height":32,"pixelRatio":2}"#)
                .unwrap_or_else(|e| panic!("{e}")),
            now,
        );
        let (mut posted, deadline) = (Vec::new(), Instant::now() + Duration::from_secs(20));
        let snapshot = loop {
            now += 16.0;
            posted.clear();
            map.frame(now, &HashMap::new(), &mut posted);
            if let Some(snapshot) = map.record().snapshot {
                break snapshot;
            }
            assert!(Instant::now() < deadline, "no snapshot: {:?}", map.record().failure);
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(posted.contains(&Event::Snapshot));
        assert_eq!((snapshot.width, snapshot.height, snapshot.pixel_ratio), (64, 32, 2.0));
        assert!(snapshot.url.starts_with("data:image/png;base64,"));
        let png =
            mln_engine::image::decode_png(map.snapshot_png().unwrap_or_default()).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((png.size.width, png.size.height), (128, 64));
        // The content's layer, over the style's.
        assert_eq!(&png.data[..4], &[0, 255, 0, 255]);

        map.command(Command::parse(r#"{"command":"jumpTo","zoom":11}"#).unwrap_or_else(|e| panic!("{e}")), now);
        let record = until(&mut map, &mut now, |record| record.camera.zoom == 11.0);
        assert_eq!(record.snapshot, None);
        assert!(map.snapshot_png().is_some());
    }

    #[test]
    fn a_snapshot_goes_to_a_file_where_the_host_has_a_place_for_them() {
        let dir = std::env::temp_dir().join("maplibre-rust-ui-tests").join(format!("files-{}", std::process::id()));
        let mut map = engine();
        map.set_snapshot_files(Some(SnapshotFiles { dir: dir.clone(), url: "app:/cache/maplibre".to_owned() }));
        let mut now = 0.0;
        until(&mut map, &mut now, |record| record.loaded);
        map.command(
            Command::parse(r#"{"command":"snapshot","width":16,"height":8}"#).unwrap_or_else(|e| panic!("{e}")),
            now,
        );
        let snapshot =
            until(&mut map, &mut now, |record| record.snapshot.is_some() || record.failure.is_some()).snapshot;
        let url = snapshot.map(|snapshot| snapshot.url).unwrap_or_default();
        let name = url.strip_prefix("app:/cache/maplibre/").unwrap_or_else(|| panic!("{url}"));
        assert_eq!(std::fs::read(dir.join(name)).ok().as_deref(), map.snapshot_png());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_location_puck_draws_on_the_map_and_answers_a_click() {
        use mln_engine::gestures::{Modes, PointerKind};

        let style = r##"{"version":8,"sources":{},"layers":[{"id":"bg","type":"background","paint":{"background-color":"#ffffff"}}]}"##;
        let mut map = engine_of(style, Options::default());
        let mut inputs = map.applied.clone();
        inputs.content = Content::parse(&format!(
            r##"{{"layers":[{{"id":"location","type":"org.maplibre.location-puck","paint":{{
                "puck-position":[{},{}],"puck-radius":16,"puck-color":"#0000ff","puck-border-width":0}}}}]}}"##,
            ZURICH[0], ZURICH[1]
        ))
        .unwrap_or_else(|e| panic!("{e}"));
        map.apply_inputs(&inputs);
        let mut now = 0.0;
        until(&mut map, &mut now, |record| record.loaded && record.bounds.is_some());

        map.command(
            Command::parse(r#"{"command":"snapshot","width":64,"height":64,"pixelRatio":1}"#)
                .unwrap_or_else(|e| panic!("{e}")),
            now,
        );
        until(&mut map, &mut now, |record| record.snapshot.is_some() || record.failure.is_some());
        let png =
            mln_engine::image::decode_png(map.snapshot_png().unwrap_or_default()).unwrap_or_else(|e| panic!("{e:?}"));
        let center = (32 * 64 + 32) * 4;
        assert_eq!(&png.data[center..center + 4], &[0, 0, 255, 255]);

        let at = ScreenCoordinate::new(200.0, 150.0);
        map.pointer(&Pointer {
            id: 0,
            phase: Phase::Down,
            x: at.x,
            y: at.y,
            touch: false,
            secondary: false,
            at_ms: now,
        });
        map.gesture(Input::PointerDown { id: 0, kind: PointerKind::Mouse, position: at, modes: Modes::default() }, now);
        now += 16.0;
        map.pointer(&Pointer { id: 0, phase: Phase::Up, x: at.x, y: at.y, touch: false, secondary: false, at_ms: now });
        map.gesture(Input::PointerUp { id: 0, position: at }, now);
        let record = until(&mut map, &mut now, |record| record.click.is_some());
        let click = record.click.unwrap_or_else(|| panic!("no click"));
        assert!(click.features.iter().any(|feature| feature.layer == "location"), "{:?}", click.features);
    }
}
