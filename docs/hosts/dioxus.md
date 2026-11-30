# Dioxus Native

`maplibre-dioxus` is the map in [Dioxus Native](https://dioxuslabs.com) apps, drawn by mln-rs as a
Blitz custom widget on Vello's wgpu device. It runs on macOS so far.

![Hello Map in Dioxus Native, with the callout over Zürich HB](../images/dioxus.webp)

A `DioxusMap` implements `blitz_dom::Widget` and mounts into RSX as an `<object>` element through
`dioxus_native::CustomWidgetAttr`. Before each frame, the widget draws the map into a texture on
Blitz's wgpu device and registers it with Vello through `RenderContext::try_register_custom_resource`,
so Vello composites the map directly with the rest of the HTML and CSS UI. The app declares its map as
[the map model](../model.md) has it, sends commands such as `flyTo` and `fitBounds`, hears of events
such as `click`, and reads the map's record. The map takes the mouse with its modifier keys, the wheel,
and touches.

## Using it

It builds on `dioxus-native` 0.8.0-alpha.4 and `blitz-dom` 0.3.0-beta.6, which share wgpu 30 with
mln-rs. `parley_engine` 0.13.0 pins `icu_segmenter ~2.3.0`, which clashes with mln-rs's `icu_collator`
2.4.0 via `icu_collections`, so until `linebender/parley#986` lands in a Parley and Blitz release,
this workspace patches Parley from a sibling checkout at `v0.13.0` with
[`dioxus/patches/parley/icu-2.4.diff`](https://github.com/birkskyum/maplibre-rust-ui/tree/main/dioxus/patches/parley).
Because of that patch and Dioxus 0.8's prerelease status, it isn't on crates.io yet; `cargo doc` in
`dioxus` builds its API.

An app launches Dioxus Native with the wgpu limits mln-rs needs (`wgpu_limits()`), creates a
`(DioxusMap, MapHandle)` pair once, and mounts the widget in RSX:

```rust
use dioxus::prelude::*;
use dioxus_native::CustomWidgetAttr;
use maplibre_dioxus::DioxusMap;

fn app() -> Element {
    let (handle, attr) = use_hook(|| {
        let (widget, handle) = DioxusMap::new(inputs);
        (handle, CustomWidgetAttr::new(widget))
    });
    rsx! {
        object { style: "width: 100%; height: 100%;", "data": attr }
    }
}

fn main() {
    let config = dioxus_native::Config::new().with_wgpu_limits(maplibre_dioxus::wgpu_limits());
    dioxus_native::launch_cfg(app, Vec::new(), vec![Box::new(config)]);
}
```

Use `DioxusMap::with_notify` to wake a Dioxus `use_future` task when events arrive or markers move,
and send commands through `handle.command(fly_to_zurich)`.

## Markers

`handle.marker_places()` has where the content's markers at places go, and `at_marker_style` turns a
`MarkerPlace` into an inline CSS `style` string (`position: absolute`, `left`, `top`, `translate`,
`rotate` and `scaleY`, or `display: none` when hidden). Because Blitz applies CSS transforms, a
marker turns with the map's bearing and squashes as it pitches, as GL JS's `Marker` does.

```rust
// in the content: "markers": {"station": {"lngLat": [8.5402, 47.3779], "anchor": "bottom"}}
div { class: "map-box",
    object { class: "map-canvas", "data": attr }
    div { style: "{maplibre_dioxus::at_marker_style(&station())}", "Trains" }
}
```

## Running the example

[`examples/hello-map`](https://github.com/birkskyum/maplibre-rust-ui/tree/main/dioxus/examples/hello-map)
is a map of a few places in Zürich, which a tap names, with buttons that fly there, fit them in view
and turn the globe on, and a callout over the station. It needs mln-rs and Parley next to this
repository, Parley at `v0.13.0` (`c6bc8b9`) with the ICU 2.4 patch applied:

```sh
git clone https://github.com/linebender/parley && git -C parley checkout c6bc8b9
git -C parley apply "$PWD"/maplibre-rust-ui/dioxus/patches/parley/icu-2.4.diff
cd maplibre-rust-ui/dioxus
cargo run -p hello-map-dioxus
cargo test -p hello-map-dioxus -- --ignored   # a short walk offscreen, saved in target/tmp/hello-map-walk
```

The walk drives `DioxusDocument` offscreen with Vello on wgpu and shows no window. The map loads,
flies to Zürich, a tap names Zürich HB, and the places fit in view.

## Not done yet

- Publishing on crates.io once Parley, Blitz and Dioxus Native 0.8 release on ICU 2.4 and wgpu 30.
- Windows, Linux, iOS and Android, where Dioxus Native also renders with Vello on wgpu.
- Trackpad pinch and rotation, which Blitz doesn't pass as gesture events yet.
