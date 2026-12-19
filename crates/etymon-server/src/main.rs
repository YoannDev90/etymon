//! The `etymon-server` binary.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use etymon_auth::Scope;
use etymon_server::auth::{StaticTokens, generate_token, token_entry};
use etymon_server::config::{Config, TokenFile};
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
    /// Manage static tokens.
    Token {
        /// Token action.
        #[command(subcommand)]
        action: TokenAction,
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

#[derive(Debug, Subcommand)]
enum TokenAction {
    /// Create a token, print it once and store only its hash.
    Create {
        /// Repository the token may access.
        #[arg(long)]
        repo: String,
        /// Human-readable token name.
        #[arg(long)]
        name: String,
        /// Scope: read, append or admin. Repeat for several scopes.
        #[arg(long = "scope", required = true)]
        scopes: Vec<String>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let config =
        Config::load(&cli.config).with_context(|| format!("read {}", cli.config.display()))?;
    let repositories = Repositories::new(config.server.data.clone());
    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => {
            let token_path = config.tokens_path();
            let tokens = if token_path.exists() {
                Some(
                    StaticTokens::from_file(&token_path)
                        .with_context(|| format!("read {}", token_path.display()))?,
                )
            } else if config.server.tokens.is_some() {
                anyhow::bail!("token file {} does not exist", token_path.display());
            } else {
                None
            };
            let server = match tokens {
                Some(tokens) => {
                    Server::bind_authorized(repositories, config.server.listen.as_str(), tokens)
                }
                None => Server::bind(repositories, config.server.listen.as_str()),
            }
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
        Command::Token {
            action: TokenAction::Create { repo, name, scopes },
        } => {
            let repo = RepositoryName::parse(&repo).map_err(|error| anyhow::anyhow!(error))?;
            let scopes = scopes
                .iter()
                .map(|scope| Scope::parse(scope).map_err(|error| anyhow::anyhow!(error)))
                .collect::<Result<Vec<_>>>()?;
            let token =
                generate_token().map_err(|error| anyhow::anyhow!("generate token: {error}"))?;
            let entry = token_entry(&name, &token, vec![repo], scopes);
            let path = config.tokens_path();
            TokenFile::append(&path, entry).with_context(|| format!("write {}", path.display()))?;
            println!("{token}");
        }
    }
    Ok(())
}
