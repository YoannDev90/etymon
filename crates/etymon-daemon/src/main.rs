//! The `etyemond` binary.

use std::path::Path;
use std::process::ExitCode;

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

fn help() {
    println!(
        "etyemond {}\n\
         Serve one repository over its Unix socket.\n\
         \n\
         Usage: etyemond [REPOSITORY]\n\
         \n\
         Arguments:\n\
           REPOSITORY  Repository root, or a directory inside one (default: .)\n\
         \n\
         Options:\n\
           -h, --help     Print this help\n\
           -V, --version  Print the version",
        env!("CARGO_PKG_VERSION")
    );
}
