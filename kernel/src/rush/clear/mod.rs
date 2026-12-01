/// Clear the screen.
pub fn clear() {
    kidneyos_shared::console::lock().video.clear_screen();
}
