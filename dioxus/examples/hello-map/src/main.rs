//! Hello Map in Dioxus Native.

use std::any::Any;

use dioxus_native::{LogicalSize, WindowAttributes};

fn main() {
    let config: Vec<Box<dyn Any>> = vec![
        Box::new(maplibre_dioxus::wgpu_limits()),
        Box::new(WindowAttributes::default().with_title("Hello Map").with_surface_size(LogicalSize::new(900.0, 640.0))),
    ];
    dioxus_native::launch_cfg(hello_map_dioxus::app, Vec::new(), config);
}
