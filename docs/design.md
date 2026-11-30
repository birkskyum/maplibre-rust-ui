# Design

## One model, any host

An app declares a map ([the map model](model.md)): a base style, its own content over it, a
camera and options. It sends commands as JSON, hears of the events it listens for, and reads the map's
record, all with MapLibre GL JS's names. Nothing in that model names a UI framework or an engine. A
camera moves the map only when its value changes, so the person can pan freely and the app moves the
map again by changing the value. That is how `@exact/maps` treats its camera props too.

The core's [`Engine`](https://github.com/birkskyum/maplibre-rust-ui/blob/main/core/src/engine.rs) draws that map, and each UI framework has a host that gives
the engine somewhere to draw and its input, and gives the app the model in the framework's own terms.
In Exact the map is a canvas surface named `maplibre` with nine named arguments, commands come in
through `postMessage`, events go out to the canvas's `message=` action, and the app reads the record
as `exactSurface("maplibre")` ([`protocol.rs`](https://github.com/birkskyum/maplibre-rust-ui/blob/main/exact/package/rust/src/protocol.rs)).

The engine draws with mln-rs, through its runtime, whose API mirrors maplibre-native-ffi's C API one
to one. MapLibre Native can stand in for it through maplibre-native-ffi, which takes the same calls,
for an app that wants the more mature engine. That isn't built yet.

## Content, the way MapLibre Compose does it

The app declares its own sources and layers over the base style, and the map follows that
declaration as the app's state changes. In MapLibre Compose the declaration is a composable block. In
Exact it is the `content` argument, the style specification's JSON, which the data module builds from
the app's state, typed in TypeScript.

- A layer draws above the base style and above the content's layers before it, under the layer its
  `beforeId` names, or under the base style's first layer of the type its `beforeType` names, so
  `"beforeType": "symbol"` draws it under the labels whatever the style calls them. `afterId` and
  `afterType` draw it directly above a base layer, or above the base style's last layer of a type.
- When the content changes, the map does the least it can. A GeoJSON source takes new data in place,
  and a layer takes changed paint and layout properties, filter and zoom range in place. A changed
  source type or tiles, a changed layer type or source, or a new order removes and adds those layers
  and sources again.
- Content is applied once the style has loaded, and again after a new style loads, so switching base
  styles keeps it.
- `projection`, `sky`, `light` and `terrain` set the style's root properties over the base style's,
  which come back when the content drops them, and `state` sets the values its `global-state`
  expressions read. What an engine doesn't draw is reported in the record's `failure` and an `error`
  event, and doesn't refuse the canvas, since another engine may draw it.
- `images` names the app's images that layers use, such as an `icon-image`, by their paths under
  `assets/`. The surface asks Exact for each, decodes it with mln-rs and adds it to the style.
- A click queries the content's layers at the point, widened by `hitPadding`, and the record's `click`
  lists their features topmost first, with `id`, `layer`, `source`, `sourceLayer` and `properties`,
  and its `lngLat` and `point` as GL JS's `MapMouseEvent` has them (`{lng, lat}`, `{x, y}`). A
  secondary click or a touch held still for half a second is a `contextmenu`, as a browser makes
  one, and its release is no click. A cluster's feature carries `clusterExpansionZoom`, the zoom
  GL JS's `getClusterExpansionZoom` answers, so the app can zoom in to split it with one command.
- `markers` holds children of the canvas at places on the map, by their `testId`, with GL JS's
  `Marker` options `lngLat`, `anchor`, `offset`, `rotation`, `rotationAlignment` and
  `pitchAlignment`. The rest of the canvas's children stay where the layout puts them, as controls
  over the map do.

Events reach Contract as plain names because Contract has no JSON reader, and the details go in the
record, which the app reads as a shape of its own. The record's camera is the one at rest, so the
record changes when something happens and not on every frame of a gesture.

## Markers

A marker is a child of the map's canvas in the app's own Contract, such as a callout with a button,
laid out at its own size (`position="absolute"`). Exact's GPU canvas can hand a surface each of its
children and ask, after every frame, where the surface put each one (`ChildrenMode::Each` and
`Surface::placement`). The map answers with the marker's anchor at its place on the map as drawn
that frame, and Exact hit-tests the child and reports it to accessibility and to an agent there, so
a marker is tapped, read out and driven like any other node. A marker whose place is off the canvas
or behind the globe is hidden, which takes it out of hit-testing and accessibility too.

A placement is a homography, so a marker turns and tilts as GL JS's does: `rotationAlignment: "map"`
turns it with the bearing and `pitchAlignment: "map"` lays it on the map as it pitches, both about
its anchor. A marker without `lngLat` stays where the layout put it and only turns, which is a
compass: the example's turns its needle with the map, flattens it with the pitch as GL JS's
`visualizePitch` does, and puts north back up when tapped.

Who draws the marker's pixels depends on the host. On Apple the host paints each child into a
texture and the map draws the placed ones over its frame, in the same pass, so a marker never lags
the map. On Android (and Linux and the web) the host draws the child itself at the placement. The
canvas asks for children one by one only while the content has markers, since capturing each costs
the host more than its ordinary overlay.

## How the engine draws

The map lives on mln-rs's runtime, on a thread of the runtime's own. The host's thread sends it
commands, which run there in order and report later through their completions. The map publishes a
snapshot of its state after each, which the host's thread reads at any time without waiting: markers,
clicks and the gestures take the camera from it. Each frame the engine demands a frame of what changed.

A render session attached to the map draws it into what the host gives it.

- **The host's textures.** Exact hands a surface a wgpu device and a target texture each frame, so its
  host makes a texture of its own on that device and lends it to the session as a ring of one. The
  session renders on the surface's thread, only while the surface services it, so a frame goes to the
  device's queue before the surface's draw, which samples the texture into Exact's target with one
  full-screen triangle. The next frame renders on a later service, after Exact submitted that draw.
- **A surface.** A native view's Metal layer or Android surface takes the session's frames, which it
  renders on a thread of its own. Native Shell gives the map a native view of its own, and on macOS its
  host makes that view's layer a `CAMetalLayer` and hands the session a wgpu surface of it, made on the
  main thread. Whisker's views are Swift and Kotlin, so its host's Swift view makes its layer a
  `CAMetalLayer` and hands it to the crate's C functions, with its props, size and input. Both drive
  the map through the core's `Component`, which takes props, commands and
  input and returns the events to post. A covered macOS window gets no drawables, so the map draws
  nothing there, and a click finds its features in the last frame drawn.

The map's animation clock is the host's, so `flyTo` and the momentum of a release follow an agent's
`clock` as everything else in an Exact app does. The runtime has no call for it yet, so the engine sets
the core map's frame time through `Map::with_core`. Tiles still load in real time. The host asks for
another frame while the map has updates it hasn't drawn, loads, animates or follows a gesture, and for
none once everything has drawn.

A click asks the session for the features the content's layers drew there, and for a cluster's
expansion zoom, and reaches the app once both answered, a frame or two later.

Input goes to mln-rs's `GestureRecognizer` (`mln_engine::gestures`), which has GL JS's gesture set of
drag, double click, two-finger pinch and rotate, and moves the map with the camera deltas
maplibre-native-ffi's C API takes. Each host says what a press does from its buttons and keys (the
secondary button or Control rotates and tilts, Shift zooms to a box), and turns wheels and keys into
camera deltas: a wheel's detent a third of a level, eased, and a trackpad's point 1/300 level.

What a map loads stays in a cache database on disk, which every map of the app shares, so a map loads
its style and tiles from there the next time, and without a network. The offline regions are in it
too, downloads the app's user asked for, so it is in the app's data directory, as MapLibre Native
keeps its own, where the system doesn't clear it as it clears caches: `Library/Application Support`
on Apple's platforms, which is the app's own in a sandbox, the context's files directory on Android,
which `android_init` asks for, and the user's data directory on Linux and Windows, each in a folder
of the app's. In Exact it is in the session's `app:/data`, which Exact gives the surface. A host or
an app moves it with `set_cache_path` before its first map, or keeps it in memory. A database the
runtime can't open leaves the cache in memory, and the app hears why as a failure. The browser caches
the requests itself.

The app's maps share one mln-rs runtime, as the runtime is made to hold them, so the database has one
connection. Runtimes of their own would each open it, and one connection could then wait without end
for another's lock.

## Following MapLibre Compose

[MapLibre Compose](https://maplibre.org/maplibre-compose/) is the project this one learns the most
from. It brings MapLibre to Compose Multiplatform, on MapLibre Native on Android, iOS and desktop and
on GL JS on the web, and its declarative map, where the app composes sources and layers over a base
style and the map follows the app's state, is the model [the content](#content-the-way-maplibre-compose-does-it)
copies. It is also much further along. It has typed expressions in Kotlin, Material 3 controls,
requests the app answers itself, a location layer, and the same map presented in CarPlay, Android
Auto, UIKit, SwiftUI or React, and it draws with MapLibre Native, which is far more proven than
mln-rs.

The table follows its guides and says where maplibre-rust-ui is on each, so it doubles as a list of
what is still to learn from it.

| MapLibre Compose's guide | What MapLibre Compose has | maplibre-rust-ui |
|---|---|---|
| Style the map | A base style that follows the app's state, such as its theme | A base style the app changes with `setStyle` or a new `style`, keeping the content, which can set the style's `projection` (a globe), `sky`, `light` and `terrain` |
| Control the camera | `MapState`, with eased and flown moves, fitting bounds, camera padding, and moves that keep a point on the screen or the map fixed | `jumpTo`, `easeTo`, `flyTo` and `fitBounds` with camera `padding`, moves about a place with `around`, the camera at rest and what it shows in the record, and zoom, pitch and bounds limits in `options`. No moves about a point of the screen |
| Add data to the map | GeoJSON, vector, raster and image sources, a composable for each layer type, `Anchor` to place layers among the base style's, and typed expressions in Kotlin | The same sources and layers as the style specification's JSON, placed below or above a base layer or the first or last of a type, as `Anchor.Below` and `Anchor.Above` do, GeoJSON clusters with each one's expansion zoom, and values for `global-state` expressions. Expressions are the specification's untyped JSON, and there is no feature state |
| Add images and icons | Icons from a painter, a bitmap or the style's sprite, image sources, and a resolver for missing images | Images from the app's assets, named in the content |
| Handle gestures and clicks | Switches for each gesture, clicks and long clicks on the map and on each layer, passed from the front until one takes it, and hit padding | Switches for the gestures in `options`, and clicks and context menus as events with the content's features under them and hit padding. A click goes to the app as one event, not to each layer |
| Overlay Compose UI | Material 3's scale bar, compass, zoom buttons and attribution, and Compose UI placed at a place on the map or pointing to one off the screen | Markers as GL JS has them, holding the host's own UI at places on the map in every host, turning and tilting with it in Whisker, Dioxus Native and Exact (and turning in Slint and FerroUI), a compass as a marker, and the attribution as text in the record. No scale bar or zoom buttons |
| Show the user's location | A location and heading provider, a location layer, and an effect that follows the user | An `org.maplibre.location-puck` layer (with accuracy ring, heading cone, 3D terrain support and clicks), driven by the host's location provider such as Exact's `@exact/geolocation` in Hello Map. No follow-camera mode yet |
| Capture a map image | A snapshotter | A `snapshot` command, which renders the map's style, content and camera offscreen and gives the PNG as a `data:` URL in the record, and in full to a host in Rust |
| Download maps for offline use | Offline downloads on every platform but the web | Offline regions by name, downloaded, paused, refreshed and deleted with commands, and listed with their progress in the record. What maps load also stays in a cache database on disk |
| Rewrite or serve map requests | Requests the app rewrites or answers itself | Rules that rewrite a request's URL, add query parameters and send headers, by URL prefix and resource type. The app doesn't answer requests itself yet |
| Present outside Compose UI | The same map state shown in CarPlay, Android Auto, UIKit, SwiftUI or React | What the hosts do, one model shown in Slint, egui, Bevy, Iced, Dioxus Native, GPUI, FerroUI, Native Shell, Whisker and Exact |

## What Exact would need to change

Found while building the prototype on exact2 `85c1b9c5`, which it has since moved to `10dea87d0`.
Filed: [#425](https://github.com/expo/exact/issues/425) (10), [#426](https://github.com/expo/exact/issues/426) (2, 3), [#427](https://github.com/expo/exact/issues/427) (1) and [#428](https://github.com/expo/exact/issues/428) (4), [#743](https://github.com/expo/exact/issues/743) (11), [#809](https://github.com/expo/exact/issues/809) (12) and [#839](https://github.com/expo/exact/issues/839) (13).

1. **A package couldn't ship a GPU surface.** Surfaces were registered in the app's own `gpu/` crate,
   so each app wrote a three-line registry naming `maplibre_exact::mln::surface`. Fixed in
   `42e805cd3`, where a package's `exact.json` declares its surfaces and Exact builds its crate into
   a module of its own, so the map is a dependency and nothing more.
2. **Rust 1.97.0 was pinned and enforced**, where mln-rs needs 1.98. Fixed in `1fe9821f`, which
   builds exact2 with 1.99.1.
3. **Vendored crates pinned `ureq = "=3.4.0"`**, and `contract-lower` `icu_locale = "=2.3.0"`, where
   mln-rs needs ureq 3.5 and icu_locale 2.4. Fixed in `3a9517f3`, which gives `ibex2` a copy of ureq
   of its own and leaves both to the app, and in `946156526`, which moves the web build's
   wasm-bindgen from 0.2.127 to the 0.2.130 that mln-rs pins.
4. **No modifier keys on pointer and wheel events, and no platform pinch.** Fixed in `21834f674`,
   which gives them the web's modifier keys and sends a trackpad's magnify as a wheel with Control,
   as browsers do. A trackpad's rotation still isn't sent.
5. **`exact lock` resolves offline first and fails rather than fetching** when a new dependency needs
   a version the offline index lacks (`objc2` 0.6.5 here). A plain `cargo metadata` fetched it. It
   also keeps a locked version that a path dependency has since ruled out (`thiserror` 2.0.20, once
   mln-rs asked for `^2.0.21`) and fails, where `cargo update -p thiserror` raises just that one.
6. **An Android build of an app with no icons fails** writing `icons/res.key` into a folder it never
   made. The example declares an icon.
7. **A message to a canvas with no `message=` action** is ignored on Apple and refused on Android
   (`NoHandler`). The map posts only the events the app lists, so an app without the action works on
   both.
8. **A surface's record shares the agent's view of a canvas with the host's own fields**, so a record
   field named `error` reads as a refused canvas and stops a drive. The record says `failure`.
9. **An app's own workspace isn't given a new platform's crate** by the native verb, only by
   `exact update`, which a GPU module's app has to know to run.
10. **iOS handed a surface the wrong pixels for its children one by one** (`ChildrenMode::Each`).
    The compass showed the locate button's arrow, and the callout was blank, on an iPhone 17 Pro
    (iOS 27.2) and the iOS 26.5 simulator. Fixed in `9c487235d`, where the GPU capture draws only a
    layer tree Core Animation has committed. The prototype had captured each child on the CPU.
11. **A GPU surface on Android got neither the app's Java VM nor its context**, which mln-rs 0.0.12
    needs to fetch over `HttpURLConnection`, else the map loads no style there
    ([#743](https://github.com/expo/exact/issues/743)). Fixed in `758b7bd2`, whose
    `exact_gpu::android_init!` gives a GPU module both before its first surface. The module Exact
    generates for a package has no such line, so the package's crate defines the entry itself,
    which the module exports as it does any `#[no_mangle]` function of its crates.
12. **A package's lock gave exact-gpu's crates the SDK's versions** of the crates it shares with
    them, so the SDK's serde_json 1.0.151 replaced the 1.0.154 that mln-rs needs and the build
    stopped, as in #426 ([#809](https://github.com/expo/exact/issues/809)). Fixed in
    `d69b9614f`, which keeps the package's newer compatible versions and otherwise starts from the
    package's whole lock, so a freshly resolved lock builds too.
13. **A GPU surface couldn't reach the app's `app:/data`, `app:/cache` or `app:/tmp`**, which Exact
    gave only a package's Swift and Kotlin, so the cache database went where the core guessed, which
    isn't an agent drive's store, and a snapshot reached the app only as a `data:` URL of at most
    1 MiB ([#839](https://github.com/expo/exact/issues/839)). Fixed in `6758f7d0c`, whose
    `Surface::storage` gives each canvas its session's directories before its first bind. The
    database is in `app:/data` and the snapshots are files in `app:/cache`.

## What mln-rs would need

1. **A frame time in the runtime.** The engine sets the host's clock through `Map::with_core`, which
   reaches past the runtime's API.
2. **A map on the page's thread in the browser.** Exact's GPU module runs on the page thread with the
   page's WebGPU device, while mln-rs's browser build runs its map in a Web Worker on an
   `OffscreenCanvas`.
3. **A view's surface on a session of its own thread on macOS.** A session builds a window's surface
   on the thread that renders, and wgpu takes an AppKit view's layer only on the main thread, so a
   session on `Driver::CoreWorker` given `Surface::window` of an `NSView` panics ("can only access
   NSView on the main thread"). Native Shell's host makes the wgpu surface from the view's layer
   itself, on the main thread, and hands it over with `Surface::wgpu`.

Five needs are met.

- A host renders into its own textures with `BorrowedTarget`, on every mln-rs backend.
- mln-rs fetches through Android's own `HttpURLConnection` once a host gives it the app's Java VM
  and context, which the core's `component::android_init` passes on. Whisker's host does at its
  first view.
- mln-rs links Apple's own SQLite on Apple's platforms, as Exact's own crates do
  ([maplibre/mln-rs#344](https://github.com/maplibre/mln-rs/pull/344)). The SQLite it built in probed
  filesystem types with `statfs`, which Apple counts as a disk-space API whose use an app's privacy
  manifest must give a reason for, and none of Apple's reasons fits, so Exact's iOS build refused the
  app.
- A surface keeps presenting on Vulkan after the map rests
  ([maplibre/mln-rs#343](https://github.com/maplibre/mln-rs/pull/343)). After ten seconds without a
  frame the WebGPU surface asks to be reconfigured, and with its size unchanged it dropped the frame's
  acquired texture unpresented. Metal takes such a drawable back and Vulkan doesn't, so on Android
  each rest of the map cost the swapchain an image, until none was left and the map stopped drawing
  ("dequeueBuffer timed out").
- The gesture recognizer's camera trait and events are public again, and its options have switches
  for rotating, pitching and scroll zoom
  ([maplibre/mln-rs#350](https://github.com/maplibre/mln-rs/pull/350)). A host on the runtime has the
  map on the runtime's thread, so its camera reads the map's snapshot and sends the recognizer's
  deltas as commands, which takes implementing `GestureCamera` outside mln-rs.

## What GPUI would need

1. **BGRA surfaces in its Metal renderer.** GPUI draws an IOSurface where an element is, without a
   copy, through its `surface` primitive, but only in the YCbCr format that video calls send, which
   would smear the colours of a map's labels. The prototype draws BGRA surfaces too, with a second
   pipeline whose fragment shader samples one texture ([`gpui/patches/zed`](https://github.com/birkskyum/maplibre-rust-ui/tree/main/gpui/patches/zed)).
2. **Surfaces in its DirectX and wgpu renderers.** Its DirectX renderer takes surfaces and draws
   none, and its wgpu renderer, on Linux and the web, takes none. mln-rs shares DXGI textures and
   dmabufs, which those renderers would draw as the Metal one draws IOSurfaces.

## Where it runs

- Slint, egui, Bevy, Iced, Dioxus Native, GPUI, FerroUI and Native Shell on macOS, and Whisker on the iOS simulator (iOS 26.5): the style, the
  content's places, `flyTo`, a tap naming a place and `fitBounds`, each in a scripted walk. Native
  Shell on the iOS simulator too, without the tap. Whisker on an Android 15 emulator, with the
  emulator's own touches: the buttons, a tap naming a place and a drag, with pauses past the
  surface's ten seconds between them. The station's callout in Slint, egui, Bevy, Iced, Dioxus Native,
  GPUI, FerroUI, Whisker and Native Shell (on iOS), and on Whisker's iOS and Android also turned and
  tilted with the map. Iced's walk drives `iced_wgpu::Renderer` offscreen with `wgpu::Limits::default()`,
  Dioxus Native's walk renders `DioxusDocument` offscreen with Vello on wgpu, GPUI's walk runs in its
  headless context whose Metal renderer draws the map's IOSurfaces into its images, and FerroUI's walk
  runs in a window off every screen with its tap and wheel going through FerroUI's input.

- Exact on macOS, iOS on an iPhone 17 Pro (iOS 27.2) and Android on a Pixel 9a, from the same surface: the
  style, the content's route and pins, `flyTo`, `fitBounds`, a tap selecting a pin, and the
  attribution. The callout marker and its button, clusters zooming in, camera padding and a
  right-click on macOS, and the callout, the compass and a long press on Android and on the
  iPhone (the compass turning there on the iOS 26.5 simulator, since the phone's Metal HUD sits
  over it). The globe, the relief and the located dot on macOS and Android. On the iPhone the map took 1.5 ms of GPU time a frame while panning. Android draws with
  wgpu's Vulkan backend, and mln-rs fetched over its ureq transport there before 0.0.12, where Apple
  uses NSURLSession. With the map as a package, the Pixel and the iPhone drew the style, flew to
  Zürich and showed a pin's callout on Exact `42e805cd3`, and the iPhone and the iOS 26.5
  simulator again on `d69b9614f`. On `10dea87d0`, a snapshot shown from `app:/cache` and central
  Zürich downloaded as an offline region, on macOS, where the region was there again after a
  relaunch and then deleted, the iOS 26.5 simulator, the iPhone and an Android 15 emulator. On
  `5d9628883` with mln-rs `v0.0.21`, the `org.maplibre.location-puck` layer (with accuracy ring and
  heading cone) over 3D terrain and hillshade ran on macOS, the iPhone 17 Pro and the Pixel 9a.
- A phone build needs a development profile for the app's bundle id that includes the phone. Exact
  uses one that is installed and doesn't create it, so the first time it is made with Xcode's
  automatic signing (`xcodebuild -allowProvisioningUpdates` on any app target with the bundle id).

## Not done yet

- The web, Linux and Windows builds. The web is blocked on mln-rs's worker model.
- The rest of the table above.
- Accessibility of the map itself beyond the canvas's `aria-label`.
- In Exact, the record's name, `maplibre`, belongs to the first of several maps on one screen.
- Slint, egui, Bevy, Iced, Dioxus Native, GPUI and FerroUI beyond macOS, Native Shell on Android, Whisker on macOS, and Whisker on an
  Android phone.
- MapLibre Native through maplibre-native-ffi, and GL JS on the web, as engines behind `Component`.
