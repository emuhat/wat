/// Greedy word-wrap: splits `text` into lines that each fit within
/// `max_width` when rendered in `font`. A single word wider than
/// `max_width` is kept on its own line (will visually overflow rather
/// than disappear). Returns at least one (possibly empty) line.
pub fn wrap_text(font: &skia_safe::Font, text: &str, max_width: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0.0f32;
    let (space_width, _) = font.measure_str(" ", None);

    for word in text.split_whitespace() {
        let (word_width, _) = font.measure_str(word, None);
        if current.is_empty() {
            current.push_str(word);
            current_width = word_width;
        } else if current_width + space_width + word_width <= max_width {
            current.push(' ');
            current.push_str(word);
            current_width += space_width + word_width;
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
            current_width = word_width;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}
