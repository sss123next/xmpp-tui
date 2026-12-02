//! xmpp-tui — терминальный XMPP-клиент на Rust.

use clap::Parser;
use tracing_subscriber::EnvFilter;
use xmpp_tui::{config, tui, xmpp};

#[derive(Parser)]
#[command(name = "xmpp-tui", version, about = "Terminal XMPP client")]
struct Cli {
    #[arg(short, long)]
    config: Option<String>,
    #[arg(long, default_value = "info")]
    log_level: String,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> color_eyre::Result<()> {
    color_eyre::install()?;
    let cli = Cli::parse();

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(&cli.log_level))
        .with_target(false)
        .compact()
        .init();

    // Устанавливаем rustls crypto provider (aws-lc-rs по умолчанию)
    tokio_xmpp::rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("failed to install rustls crypto provider");

    // Загрузка конфига
    let cfg: config::Config = if let Some(path) = &cli.config {
        let data = std::fs::read_to_string(path)?;
        toml::from_str(&data)?
    } else {
        config::Config::load()?
    };

    tracing::info!("Loaded {} account(s)", cfg.account.len());

    let account = cfg.account.into_iter().next()
        .ok_or_else(|| color_eyre::eyre::eyre!("No accounts in config"))?;

    let jid = account.jid.clone();

    // Запуск XMPP-клиента (в отдельной задаче)
    let (xmpp_client, mut xmpp_event_rx) = xmpp::XmppClient::spawn(account);

    // Запуск TUI (блокирует до выхода)
    let res = tui::run_tui(jid, &mut xmpp_event_rx, xmpp_client.cmd_tx).await;

    // Даём XMPP-задаче время корректно закрыться
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    res
}
