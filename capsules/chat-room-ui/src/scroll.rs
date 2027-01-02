//! Follow new messages or keep the reader's position.

use super::*;

pub(super) fn should_follow_scroll(element: &HtmlElement) -> bool {
    let gap = element.scroll_height() - element.client_height() - element.scroll_top();
    gap <= AUTO_SCROLL_THRESHOLD_PX
}

pub(super) fn restore_scroll_position(element: &HtmlElement, scroll_top: i32) {
    element.set_scroll_top(scroll_top);
}

pub(super) fn scroll_to_bottom(element: &HtmlElement) {
    element.set_scroll_top(element.scroll_height());
}

pub(super) fn schedule_scroll_to_bottom(element: HtmlElement) {
    let raf_element = element.clone();
    let timeout_element = element.clone();
    let late_element = element.clone();
    let callback = Closure::<dyn FnMut()>::wrap(Box::new(move || {
        raf_element.set_scroll_top(raf_element.scroll_height());
    }));
    if let Some(window) = window() {
        let _ = window.request_animation_frame(callback.as_ref().unchecked_ref());
    }
    callback.forget();

    let timeout = Closure::<dyn FnMut()>::wrap(Box::new(move || {
        timeout_element.set_scroll_top(timeout_element.scroll_height());
    }));
    if let Some(window) = window() {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            timeout.as_ref().unchecked_ref(),
            80,
        );
    }
    timeout.forget();

    let late_timeout = Closure::<dyn FnMut()>::wrap(Box::new(move || {
        late_element.set_scroll_top(late_element.scroll_height());
    }));
    if let Some(window) = window() {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            late_timeout.as_ref().unchecked_ref(),
            220,
        );
    }
    late_timeout.forget();
}
