//! Stable asset colors, including the fixed Others color.
use super::OTHERS_COLOR;
use ratatui::style::Color;
pub fn asset_color(index: usize) -> Color {
    if index >= OTHERS_COLOR - 1 {
        return Color::Rgb(164, 170, 180);
    }
    const PALETTE: [(u8, u8, u8); 16] = [
        (72, 207, 173),
        (91, 160, 255),
        (255, 210, 92),
        (187, 147, 255),
        (255, 159, 90),
        (255, 112, 157),
        (84, 216, 241),
        (174, 219, 97),
        (225, 154, 255),
        (255, 130, 111),
        (111, 196, 255),
        (231, 215, 143),
        (148, 211, 190),
        (166, 170, 255),
        (243, 165, 205),
        (201, 205, 114),
    ];
    if let Some(&(r, g, b)) = PALETTE.get(index) {
        return Color::Rgb(r, g, b);
    }
    // Extend the palette instead of cycling and reusing its first colors.
    let hue = index as f64 * 137.507764 % 360.0;
    let saturation = 0.55 + (index % 5) as f64 * 0.065;
    let value = 0.80 + (index % 3) as f64 * 0.08;
    let c = value * saturation;
    let x = c * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
    let m = value - c;
    let (r, g, b) = match (hue / 60.0) as u8 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Color::Rgb(
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}
