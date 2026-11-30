# maplibre-rust-ui

MapLibre maps for Rust UI frameworks, drawn by [mln-rs](https://github.com/maplibre/mln-rs), the Rust
port of MapLibre Native.

An app declares its map as a base style, the app's own sources and layers over it, a camera and
options, all in JSON with MapLibre GL JS's names. The app sends the map commands such as `flyTo` and
`fitBounds`, hears of events such as `click` and `moveend`, and reads the map's record. That side
looks the same whichever framework hosts the map.

The core and the Slint, egui, Bevy, FerroUI, Native Shell and Whisker hosts are on crates.io, so an
app adds its framework's host with `cargo add maplibre-slint` or the like. The Exact host is on npm, as
`maplibre-exact`.

**[The docs](https://birkskyum.github.io/maplibre-rust-ui/)** have how to use it, [the map model](https://birkskyum.github.io/maplibre-rust-ui/model/), each host, and
[how it works](https://birkskyum.github.io/maplibre-rust-ui/design/).

## Layout

- [`core`](core) is the `maplibre-rust-ui` crate, the map an app declares and the engine that draws
  it with mln-rs's runtime into what a host gives it ([API](https://birkskyum.github.io/maplibre-rust-ui/api/maplibre_rust_ui/)).
- [`slint`](slint) is the map in [Slint](https://birkskyum.github.io/maplibre-rust-ui/hosts/slint/) apps, on macOS.
- [`egui`](egui) is the map in [egui](https://birkskyum.github.io/maplibre-rust-ui/hosts/egui/) apps, on macOS.
- [`bevy`](bevy) is the map in [Bevy](https://birkskyum.github.io/maplibre-rust-ui/hosts/bevy/) apps, on macOS.
- [`iced`](iced) is the map in [Iced](https://birkskyum.github.io/maplibre-rust-ui/hosts/iced/) apps, on macOS.
- [`dioxus`](dioxus) is the map in [Dioxus Native](https://birkskyum.github.io/maplibre-rust-ui/hosts/dioxus/) apps, on macOS.
- [`gpui`](gpui) is the map in [GPUI](https://birkskyum.github.io/maplibre-rust-ui/hosts/gpui/) apps, on macOS.
- [`ferroui`](ferroui) is the map in [FerroUI](https://birkskyum.github.io/maplibre-rust-ui/hosts/ferroui/) apps, on macOS.
- [`nsh`](nsh) is the map in [Native Shell](https://birkskyum.github.io/maplibre-rust-ui/hosts/nsh/) apps, on macOS and iOS.
- [`whisker`](whisker) is the map in [Whisker](https://birkskyum.github.io/maplibre-rust-ui/hosts/whisker/) apps, on iOS and Android.
- [`exact`](exact) is the map in [Exact](https://birkskyum.github.io/maplibre-rust-ui/hosts/exact/) apps, on macOS, iOS and Android.
- [`docs`](docs) is the docs site, built with [Zensical](https://zensical.org).

An early prototype.

## Building

The crates find mln-rs by path, as a checkout next to this repository (`../mln-rs`), at its
release `v0.0.21`. The core builds and tests on its own:

```sh
git clone https://github.com/maplibre/mln-rs && git -C mln-rs checkout -b maplibre-rust-ui v0.0.21
cd maplibre-rust-ui/core && cargo test
```

The docs build with `uvx zensical serve`, from this folder.

## Releasing

The core and the Slint, egui, Bevy, FerroUI, Native Shell and Whisker hosts go on crates.io, and the
Exact host goes on npm. The Release workflow, run by hand, publishes each whose version isn't there
yet, the crates first with the core first, and tags it. npm trusts the workflow to publish the Exact package,
so it needs no token. A new version of the core needs the hosts' `maplibre-rust-ui` versions raised
with it, and the Exact package's lock, since each host is a workspace of its own.
