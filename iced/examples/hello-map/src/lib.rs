//! Hello Map in Iced: a map of a few places in Zürich, which a tap names,
//! with buttons that fly there, fit them in view and turn the globe on, and a
//! callout over the station. `tests/walk.rs` takes it for a walk offscreen.

use iced::widget::{button, column, container, row, space, stack, text};
use iced::{Alignment, Border, Color, Element, Length, Padding, Widget};
use maplibre_iced::model::{Camera, Command, Content, Event, Inputs, Options};
use maplibre_iced::{IcedMap, at_marker};
use serde_json::json;

const STYLE: &str = "https://tiles.openfreemap.org/styles/liberty";

const PLACES: [(&str, [f64; 2]); 5] = [
    ("Grossmünster", [8.5440, 47.3701]),
    ("Fraumünster", [8.5414, 47.3697]),
    ("Zürich HB", [8.5402, 47.3779]),
    ("ETH Zürich", [8.5481, 47.3763]),
    ("Opernhaus", [8.5466, 47.3653]),
];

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

#[derive(Clone, Debug)]
pub enum Message {
    Zurich,
    Places,
    ToggleGlobe,
    Map,
}

pub struct HelloMap {
    pub map: IcedMap,
    globe: bool,
    pub status: String,
}

impl Default for HelloMap {
    fn default() -> HelloMap {
        HelloMap::new()
    }
}

impl HelloMap {
    #[must_use]
    pub fn new() -> HelloMap {
        let inputs = Inputs {
            style: STYLE.to_owned(),
            camera: Camera { center: [10.45, 51.16], zoom: 4.0, bearing: 0.0, pitch: 0.0 },
            content: content(false),
            options: Options::default(),
            events: vec![Event::Load, Event::Click, Event::Moveend],
        };
        HelloMap { map: IcedMap::new(inputs), globe: false, status: "Tap a place".to_owned() }
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Zurich => self.map.command(fly_to_zurich()),
            Message::Places => self.map.command(fit_places()),
            Message::ToggleGlobe => {
                self.globe = !self.globe;
                let mut inputs = self.map.inputs();
                inputs.content = content(self.globe);
                self.map.set_inputs(inputs);
            }
            Message::Map => self.take_events(),
        }
    }

    /// Takes the map's events: a tap names the place under it.
    pub fn take_events(&mut self) {
        for event in self.map.take_events() {
            if event == Event::Click {
                let click = self.map.record().and_then(|record| record.click);
                let name = click.and_then(|click| {
                    click.features.iter().find(|feature| feature.layer == "places").and_then(|feature| {
                        feature.properties.get("name").and_then(serde_json::Value::as_str).map(str::to_owned)
                    })
                });
                self.status = name.unwrap_or_else(|| "Tap a place".to_owned());
            }
        }
        if let Some(error) = self.map.error() {
            self.status = error;
        }
    }

    pub fn view(&self) -> Element<'static, Message> {
        let header = container(
            row![
                text("Hello Map").size(18),
                space::horizontal(),
                button("Zürich").on_press(Message::Zurich),
                button("Places").on_press(Message::Places),
                button("Globe").on_press(Message::ToggleGlobe),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding(Padding::from([8, 12]))
        .width(Length::Fill);

        let mut layers: Vec<Element<'static, Message>> = vec![self.map.view(Message::Map).boxed()];
        for place in self.map.marker_places() {
            if place.name == "station" {
                let callout =
                    container(text("Trains").size(13)).padding(Padding::from([4, 8])).style(|_| container::Style {
                        background: Some(Color::WHITE.into()),
                        text_color: Some(Color::from_rgb8(0x1d, 0x2b, 0x4f)),
                        border: Border { color: Color::from_rgb8(0xc8, 0xcf, 0xda), width: 1.0, radius: 6.0.into() },
                        ..Default::default()
                    });
                layers.push(at_marker(&place, callout).boxed());
            }
        }
        let map_area = stack(layers).width(Length::Fill).height(Length::Fill);

        let attribution = self.map.record().map(|record| record.attribution).unwrap_or_default();
        let footer = container(
            row![text(self.status.clone()).size(13), space::horizontal(), text(attribution).size(12)]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .padding(Padding::from([6, 12]))
        .width(Length::Fill);

        column![header, map_area, footer].width(Length::Fill).height(Length::Fill).boxed()
    }
}
