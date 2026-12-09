//! The `etyemond` binary.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;

use etymon_repo::Repo;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(argument) = args.next() else {
        return serve(".");
    };
    match argument.as_str() {
        "--version" | "-V" => {
            if let Some(extra) = args.next() {
                return unexpected(extra);
            }
            println!("etyemond {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "--help" | "-h" => {
            if let Some(extra) = args.next() {
                return unexpected(extra);
            }
            help();
            ExitCode::SUCCESS
        }
        "--repos" => {
            let Some(root) = args.next() else {
                eprintln!("etyemond: --repos needs a directory");
                return ExitCode::FAILURE;
            };
            if let Some(extra) = args.next() {
                return unexpected(extra);
            }
            serve_many(Path::new(&root))
        }
        target => {
            if let Some(extra) = args.next() {
                return unexpected(extra);
            }
            serve(target)
        }
    }
}

fn unexpected(argument: String) -> ExitCode {
    eprintln!("etyemond: unexpected argument {argument:?}");
    ExitCode::FAILURE
}

fn serve(target: &str) -> ExitCode {
    let repo = match Repo::discover(Path::new(target)) {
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

fn serve_many(root: &Path) -> ExitCode {
    let repos = match repositories(root) {
        Ok(repos) => repos,
        Err(error) => {
            eprintln!("etyemond: {error}");
            return ExitCode::FAILURE;
        }
    };
    if repos.is_empty() {
        eprintln!("etyemond: no repositories under {}", root.display());
        return ExitCode::FAILURE;
    }

    let mut handles = Vec::new();
    for repo in repos {
        let socket = repo.socket_path();
        println!("serving {} on {}", repo.root().display(), socket.display());
        handles.push(thread::spawn(move || etymon_daemon::serve(&repo, &socket)));
    }
    let mut failed = false;
    for handle in handles {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                eprintln!("etyemond: {error}");
                failed = true;
            }
            Err(_) => failed = true,
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Returns the repositories directly under `root`, including `root` itself.
///
/// A repository that cannot be opened is reported and skipped: one broken
/// directory must not take down the others.
fn repositories(root: &Path) -> Result<Vec<Repo>, Box<dyn std::error::Error>> {
    let mut repos = Vec::new();
    if let Some(repo) = open_repository(root) {
        repos.push(repo);
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path: PathBuf = entry.path();
        if let Some(repo) = open_repository(&path) {
            repos.push(repo);
        }
    }
    repos.sort_by(|a, b| a.root().cmp(b.root()));
    Ok(repos)
}

fn open_repository(path: &Path) -> Option<Repo> {
    if !path.join(".etymon/repo").is_file() {
        return None;
    }
    match Repo::open(path) {
        Ok(repo) => Some(repo),
        Err(error) => {
            eprintln!("etyemond: skipping {}: {error}", path.display());
            None
        }
    }
}

fn help() {
    println!(
        "etyemond {}\n\
         Serve one repository over its Unix socket, or several repositories\n\
         directly under one directory.\n\
         \n\
         Usage: etyemond [REPOSITORY]\n\
                etyemond --repos DIRECTORY\n\
         \n\
         Arguments:\n\
           REPOSITORY  Repository root, or a directory inside one (default: .)\n\
         \n\
         Options:\n\
           --repos DIRECTORY  Serve every repository directly under DIRECTORY\n\
           -h, --help         Print this help\n\
           -V, --version      Print the version",
        env!("CARGO_PKG_VERSION")
    );
}
