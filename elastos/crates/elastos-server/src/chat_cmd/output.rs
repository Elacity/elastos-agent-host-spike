use std::io::Write;

use super::ChatTerminalUi;

pub(super) fn render_chat_message(tty_ui: Option<&ChatTerminalUi>, sender: &str, content: &str) {
    let rendered = format!("<{}> {}", sender, content);
    if let Some(ui) = tty_ui {
        ui.print_event(&rendered);
    } else {
        println!("{}", rendered);
    }
}

pub(super) fn render_chat_event(tty_ui: Option<&ChatTerminalUi>, line: &str) {
    if let Some(ui) = tty_ui {
        ui.print_event(line);
    } else {
        eprintln!("{}", line);
    }
}

pub(super) fn redraw_chat_input(output: &mut dyn Write, current: &str) {
    let _ = write!(output, "\r\x1b[2K");
    if !current.is_empty() {
        let _ = write!(output, "> {}", current);
    }
    let _ = output.flush();
}
