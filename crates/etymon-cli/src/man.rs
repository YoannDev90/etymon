//! Man pages, rendered from the same `clap` definition the binary parses with.
//!
//! A page cannot drift from the command line for the same reason `--help` cannot:
//! both are the definition. Subcommands get their own page, named the way a man
//! database expects (`etymon-git-import.1`).

use std::io::Write;
use std::path::Path;

use clap::{Command, CommandFactory};

use crate::Cli;

/// Prints the top-level page, or writes one page per command into a directory.
pub fn run(out: Option<&Path>) -> anyhow::Result<()> {
    let cli = Cli::command();
    match out {
        None => {
            let mut page = Vec::new();
            clap_mangen::Man::new(rename(cli, "etymon")).render(&mut page)?;
            std::io::stdout().write_all(&page)?;
        }
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            let mut written = 0usize;
            write_pages(cli, "etymon", dir, &mut written)?;
            eprintln!("{written} pages written to {}", dir.display());
        }
    }
    Ok(())
}

fn write_pages(
    command: Command,
    name: &str,
    dir: &Path,
    written: &mut usize,
) -> anyhow::Result<()> {
    let children = command.get_subcommands().cloned().collect::<Vec<_>>();
    let mut page = Vec::new();
    clap_mangen::Man::new(rename(command, name)).render(&mut page)?;
    std::fs::write(dir.join(format!("{name}.1")), page)?;
    *written += 1;
    for child in children {
        let child_name = format!("{name}-{}", child.get_name());
        write_pages(child, &child_name, dir, written)?;
    }
    Ok(())
}

/// `clap_mangen` reads the page's name from the command, so the command is named
/// after the page rather than after the binary.
fn rename(mut command: Command, name: &str) -> Command {
    command = command
        .name(name.to_string())
        .bin_name(name.replace('-', " "));
    command
}
