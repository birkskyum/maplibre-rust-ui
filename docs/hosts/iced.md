# Iced

`maplibre-iced` is the map in [Iced](https://iced.rs) apps, drawn by mln-rs on Iced's wgpu renderer.
It runs on macOS so far.

![Hello Map in Iced, with the callout over Zürich HB](../images/iced.webp)

The map draws into a texture of its own on Iced's wgpu device during `shader::Primitive::prepare`,
before Iced draws its render pass, and a small fullscreen-triangle shader blits that texture straight
into the pass with no copy. Iced's development branch and mln-rs are on the same wgpu, 30, and Iced's
compositor asks for the limits mln-rs needs, so an app needs no extra wgpu configuration. The app
declares its map as [the map model](../model.md) has it, sends commands such as `flyTo` and
`fitBounds`, hears of events such as `click`, and reads the map's record. The map takes the mouse with
its modifier keys, the wheel and trackpad scroll, and touches.

## Using it

It builds on Iced's `master` (`98bd48fe`), since Iced 0.14 is on wgpu 27. It isn't on crates.io yet,
so an app takes it from a checkout of this repository, and `cargo doc` in `iced` builds its API.

An app keeps an `IcedMap` in its state and shows it in `view()` with a message to receive when the map
has new events or moved a marker:

```rust
struct App {
    map: maplibre_iced::IcedMap,
}

#[derive(Clone)]
enum Message {
    Map,
}

impl App {
    fn update(&mut self, message: Message) {
        match message {
            Message::Map => {
                for event in self.map.take_events() {
                    // a click's features are in self.map.record()
                }
            }
        }
    }

    fn view(&self) -> iced::Element<'_, Message> {
        self.map.view(Message::Map).into()
    }
}
```

Commands go through the map, `self.map.command(fly_to_zurich)`.

## Markers

`marker_places` has where the content's markers at places go, and `at_marker` holds any widget there,
in a `stack!` over the map, with its anchor on the point. Iced doesn't turn or tilt widgets, so a
marker stays upright.

```rust
// in the content: "markers": {"station": {"lngLat": [8.5402, 47.3779], "anchor": "bottom"}}
let mut layers = vec![self.map.view(Message::Map).boxed()];
for place in self.map.marker_places() {
    if place.name == "station" {
        layers.push(maplibre_iced::at_marker(&place, text("Trains")).boxed());
    }
}
stack(layers)
```

## Running the example

[`examples/hello-map`](https://github.com/birkskyum/maplibre-rust-ui/tree/main/iced/examples/hello-map)
is a map of a few places in Zürich, which a tap names, with buttons that fly there, fit them in view
and turn the globe on, and a callout over the station. It needs mln-rs next to this repository, as the
core does.

```sh
cd maplibre-rust-ui/iced
cargo run -p hello-map-iced
cargo test -p hello-map-iced -- --ignored   # a short walk offscreen, saved in target/tmp/hello-map-walk
```

The walk drives the app offscreen with `iced_wgpu::Renderer` and shows no window. It creates the
engine with `wgpu::Limits::default()`, as a windowed Iced app does (`iced_wgpu`'s built-in headless
device caps `max_bind_groups` at 2, which leaves out mln-rs's symbol layers). The map loads, flies to
Zürich, a tap names Zürich HB, and the places fit in view.

## Not done yet

- Publishing on crates.io once Iced 0.15 releases on wgpu 30.
- Windows, Linux and the web, where Iced also renders with wgpu.
- Trackpad pinch and rotation, which Iced doesn't pass as gesture events yet.
- Markers that turn with the map or lie on it as it pitches.
