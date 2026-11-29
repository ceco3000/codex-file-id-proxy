use std::process::ExitCode;

use clap::Parser;
use codex_file_id_proxy::{
    cli::{Cli, Command, run_cache_command},
    config::Config,
    server,
};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("codex_file_id_proxy=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init();
}

async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    let command = if cli.check_config {
        Command::CheckConfig
    } else {
        cli.command.unwrap_or(Command::Run)
    };

    match command {
        Command::Run => server::serve(config).await?,
        Command::CheckConfig => println!("{}", config.redacted_summary()),
        Command::Cache { command } => run_cache_command(&config, command).await?,
    }
    Ok(())
}
