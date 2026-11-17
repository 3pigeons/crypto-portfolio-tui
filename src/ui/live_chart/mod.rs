//! One right-aligned stacked USD column per committed realtime refresh.
mod colors;
mod data;
mod render;
#[cfg(test)]
mod tests;

pub use colors::asset_color;
pub use data::{HistoryScope, LegendAsset, legend_assets, scoped_legend_assets};
pub use render::StackedHistory;
const OTHERS_POSITIVE: &str = "chart/others/positive";
const OTHERS_NEGATIVE: &str = "chart/others/negative";
const OTHERS_COLOR: usize = usize::MAX;
