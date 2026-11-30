//! Hello Map in Iced.

use hello_map_iced::HelloMap;

fn main() -> iced::Result {
    iced::application(HelloMap::new, HelloMap::update, HelloMap::view).title("Hello Map").run()
}
