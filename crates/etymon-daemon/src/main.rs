//! The `etyemond` binary.

use std::path::Path;
use std::process::ExitCode;

use etymon_repo::Repo;

fn main() -> ExitCode {
    let target = std::env::args().nth(1).unwrap_or_else(|| ".".to_string());

    let repo = match Repo::discover(Path::new(&target)) {
        Ok(repo) => repo,
        Err(error) => {
            eprintln!("etyemond: {error}");
            return ExitCode::FAILURE;
        }
    };

    let socket = repo.socket_path();
    println!("serving {} on {}", repo.root().display(), socket.display());

    match etymon_daemon::serve(&repo, &socket) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("etyemond: {error}");
            ExitCode::FAILURE
        }
    }
}
