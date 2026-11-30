//! Hello Map in Dioxus Native: a map of a few places in Zürich, which a tap
//! names, with buttons that fly there, fit them in view and turn the globe on,
//! and a callout over the station. `tests/walk.rs` takes it for a walk
//! offscreen.

use dioxus::prelude::*;
use dioxus_native::CustomWidgetAttr;
use futures_util::StreamExt;
use maplibre_dioxus::model::{Camera, Command, Content, Event, Inputs, Options};
use maplibre_dioxus::{DioxusMap, MarkerPlace, at_marker_style};
use serde_json::json;

const STYLE: &str = "https://tiles.openfreemap.org/styles/liberty";

const PLACES: [(&str, [f64; 2]); 5] = [
    ("Grossmünster", [8.5440, 47.3701]),
    ("Fraumünster", [8.5414, 47.3697]),
    ("Zürich HB", [8.5402, 47.3779]),
    ("ETH Zürich", [8.5481, 47.3763]),
    ("Opernhaus", [8.5466, 47.3653]),
];

const CSS: &str = r#"
html, body, #main {
  margin: 0;
  padding: 0;
  width: 100%;
  height: 100%;
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  background: #f5f6f8;
  color: #1c2024;
}
.shell {
  display: flex;
  flex-direction: column;
  width: 100vw;
  height: 100vh;
}
.bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  background: #ffffff;
  border-bottom: 1px solid #d8dee4;
}
.title {
  font-size: 16px;
  font-weight: 600;
  flex: 1;
}
button {
  padding: 5px 10px;
  border: 1px solid #cfd7df;
  border-radius: 6px;
  background: #ffffff;
  color: #1c2024;
  font-size: 13px;
}
.map-box {
  position: relative;
  flex: 1;
  min-height: 0;
  width: 100%;
  overflow: hidden;
}
.map-canvas {
  display: block;
  width: 100%;
  height: 100%;
}
.callout {
  background: #ffffff;
  color: #1d2b4f;
  border: 1px solid #c8cfda;
  border-radius: 6px;
  padding: 4px 8px;
  font-size: 13px;
  font-weight: 600;
  white-space: nowrap;
  pointer-events: none;
}
.footer {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 12px;
  background: #ffffff;
  border-top: 1px solid #d8dee4;
  font-size: 12px;
}
.status {
  flex: 1;
}
.attribution {
  color: #57606a;
}
"#;

/// The places as circles with their names, over the base style, and the
/// globe when it is on.
fn content(globe: bool) -> Content {
    let features: Vec<_> = PLACES
        .iter()
        .map(|(name, at)| {
            json!({"type": "Feature", "properties": {"name": name}, "geometry": {"type": "Point", "coordinates": at}})
        })
        .collect();
    let mut content = json!({
        "sources": {"places": {"type": "geojson", "data": {"type": "FeatureCollection", "features": features}}},
        "layers": [
            {"id": "places", "type": "circle", "source": "places", "paint": {
                "circle-radius": 8, "circle-color": "#2f6fed", "circle-stroke-width": 2, "circle-stroke-color": "#ffffff"}},
            {"id": "place-names", "type": "symbol", "source": "places", "layout": {
                "text-field": ["get", "name"], "text-font": ["Noto Sans Bold"], "text-size": 13,
                "text-anchor": "top", "text-offset": [0, 0.9]},
             "paint": {"text-color": "#1d2b4f", "text-halo-color": "#ffffff", "text-halo-width": 1.5}}
        ],
        "hitPadding": 6,
        "markers": {"station": {"lngLat": PLACES[2].1, "anchor": "bottom", "offset": [0, -14]}}
    });
    if globe {
        content["projection"] = json!({"type": "globe"});
    }
    Content::parse(&content.to_string()).expect("the content is well formed")
}

fn command(json: &serde_json::Value) -> Command {
    Command::parse(&json.to_string()).expect("the command is well formed")
}

fn fly_to_zurich() -> Command {
    command(&json!({"command": "flyTo", "center": PLACES[2].1, "zoom": 14, "duration": 2000}))
}

fn fit_places() -> Command {
    let (lngs, lats): (Vec<f64>, Vec<f64>) = PLACES.iter().map(|(_, [lng, lat])| (*lng, *lat)).unzip();
    let min = |xs: &[f64]| xs.iter().copied().fold(f64::MAX, f64::min);
    let max = |xs: &[f64]| xs.iter().copied().fold(f64::MIN, f64::max);
    command(&json!({
        "command": "fitBounds",
        "bounds": [[min(&lngs), min(&lats)], [max(&lngs), max(&lats)]],
        "padding": 60
    }))
}

pub fn app() -> Element {
    let mut globe = use_signal(|| false);
    let mut status = use_signal(|| "Tap a place".to_owned());
    let mut attribution = use_signal(String::new);
    let mut station = use_signal(|| MarkerPlace {
        name: "station".to_owned(),
        x: 0.0,
        y: 0.0,
        hidden: true,
        anchor: [0.5, 1.0],
        rotate: 0.0,
        squash: 1.0,
    });

    let (handle, attr, rx) = use_hook(|| {
        let inputs = Inputs {
            style: STYLE.to_owned(),
            camera: Camera { center: [10.45, 51.16], zoom: 4.0, bearing: 0.0, pitch: 0.0 },
            content: content(false),
            options: Options::default(),
            events: vec![Event::Load, Event::Click, Event::Moveend],
        };
        let (tx, rx) = futures_channel::mpsc::unbounded();
        let (widget, handle) = DioxusMap::with_notify(inputs, move || {
            let _ = tx.unbounded_send(());
        });
        (handle, CustomWidgetAttr::new(widget), std::rc::Rc::new(std::cell::RefCell::new(Some(rx))))
    });

    let poll_handle = handle.clone();
    use_future(move || {
        let handle = poll_handle.clone();
        let rx = rx.borrow_mut().take();
        async move {
            let Some(mut rx) = rx else { return };
            while rx.next().await.is_some() {
                for event in handle.take_events() {
                    if event == Event::Click {
                        let name = handle.record().and_then(|record| record.click).and_then(|click| {
                            click.features.iter().find(|feature| feature.layer == "places").and_then(|feature| {
                                feature.properties.get("name").and_then(serde_json::Value::as_str).map(str::to_owned)
                            })
                        });
                        status.set(name.unwrap_or_else(|| "Tap a place".to_owned()));
                    }
                }
                if let Some(error) = handle.error() {
                    status.set(error);
                }
                if let Some(record) = handle.record() {
                    attribution.set(record.attribution);
                }
                if let Some(place) = handle.marker_places().into_iter().find(|place| place.name == "station") {
                    station.set(place);
                }
            }
        }
    });

    let fly = handle.clone();
    let fit = handle.clone();
    let toggle = handle.clone();
    let callout_style = at_marker_style(&station());

    rsx! {
        style { "{CSS}" }
        div { class: "shell",
            div { class: "bar",
                span { class: "title", "Hello Map" }
                button { id: "zurich", onclick: move |_| fly.command(fly_to_zurich()), "Zürich" }
                button { id: "places", onclick: move |_| fit.command(fit_places()), "Places" }
                button {
                    id: "globe",
                    onclick: move |_| {
                        let next = !globe();
                        globe.set(next);
                        let mut inputs = toggle.inputs();
                        inputs.content = content(next);
                        toggle.set_inputs(inputs);
                    },
                    "Globe"
                }
            }
            div { class: "map-box",
                object { id: "map", class: "map-canvas", "data": attr }
                div { id: "callout", class: "callout", style: "{callout_style}", "Trains" }
            }
            div { class: "footer",
                span { id: "status", class: "status", "{status}" }
                span { class: "attribution", "{attribution}" }
            }
        }
    }
}
