//! The `etymon-server` binary.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use etymon_server::config::Config;
use etymon_server::route::RepositoryName;
use etymon_server::server::{Repositories, Server};

#[derive(Debug, Parser)]
#[command(version, about = "The self-hosted multi-repository Etymon server")]
struct Cli {
    /// Server configuration file.
    #[arg(long, global = true)]
    config: PathBuf,
    /// Optional subcommand; serving is the default.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve repositories until interrupted.
    Serve,
    /// Manage repositories.
    Repo {
        /// Repository action.
        #[command(subcommand)]
        action: RepoAction,
    },
}

#[derive(Debug, Subcommand)]
enum RepoAction {
    /// Create an empty repository.
    Create {
        /// Repository name.
        name: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let config =
        Config::load(&cli.config).with_context(|| format!("read {}", cli.config.display()))?;
    let repositories = Repositories::new(config.server.data.clone());
    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => {
            let server = Server::bind(repositories, config.server.listen.as_str())
                .with_context(|| format!("listen on {}", config.server.listen))?;
            println!("serving on {}", server.addr());
            server.run()?;
        }
        Command::Repo {
            action: RepoAction::Create { name },
        } => {
            let name = RepositoryName::parse(&name).map_err(|error| anyhow::anyhow!(error))?;
            repositories.create(&name)?;
            println!("created repository {name}");
        }
    }
    Ok(())
}
