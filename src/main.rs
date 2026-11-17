#[tokio::main]
async fn main() -> anyhow::Result<()> {
    crypto_portfolio_tui::app::start().await
}
