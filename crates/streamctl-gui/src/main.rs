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

/// Run the GUI inside a `gui.run` span, with start and exit logged. Takes the
/// body so tests can run it without opening a window.
fn run_logged(body: impl FnOnce() -> iced::Result) -> iced::Result {
    let span = tracing::info_span!("gui.run", outcome = tracing::field::Empty);
    let _enter = span.enter();
    tracing::info!("gui started");
    let result = body();
    span.record("outcome", if result.is_ok() { "ok" } else { "error" });
    tracing::info!("gui exited");
    result
}

fn main() -> iced::Result {
    let _telemetry = streamctl_telemetry::init("streamctl-gui");
    run_logged(|| {
        iced::application(App::default, App::update, App::view)
            .title("streamctl")
            .run()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use streamctl_telemetry::testing::{capture, Capture};

    #[test]
    fn gui_run_span_and_logs() {
        let cap = capture();
        run_logged(|| Ok(())).unwrap();
        let spans = cap.spans_named("gui.run");
        assert_eq!(spans.len(), 1);
        assert_eq!(
            Capture::span_attr(&spans[0], "outcome").as_deref(),
            Some("ok")
        );
        let logs = cap.log_bodies();
        assert!(logs.iter().any(|b| b.contains("gui started")));
        assert!(logs.iter().any(|b| b.contains("gui exited")));
    }
}
