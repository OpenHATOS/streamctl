use iced::widget::{column, text};
use iced::Element;

#[derive(Default)]
struct App;

#[derive(Debug, Clone)]
enum Message {}

impl App {
    fn update(&mut self, _message: Message) {}

    fn view(&self) -> Element<'_, Message> {
        column![text("streamctl")].padding(20).into()
    }
}

fn main() -> iced::Result {
    iced::run("streamctl", App::update, App::view)
}
