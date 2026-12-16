mod cli;
mod copy;
mod fsops;
mod ops;
mod xattr;

use std::process::ExitCode;

fn main() -> ExitCode {
    match cli::parse(std::env::args_os().skip(1)) {
        Ok(cli::Invocation::Help) => {
            print!("{}", cli::help());
            ExitCode::SUCCESS
        }
        Ok(cli::Invocation::Version) => {
            println!("fmv {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(cli::Invocation::Completions(shell)) => {
            print!("{}", cli::completions(shell));
            ExitCode::SUCCESS
        }
        Ok(cli::Invocation::Run(options)) => ops::run(&options),
        Err(message) => {
            eprintln!("fmv: {message}");
            eprintln!("Try 'fmv --help' for more information.");
            ExitCode::FAILURE
        }
    }
}
