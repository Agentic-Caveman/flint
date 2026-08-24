use clap::Parser;
use flint_cli::{run, Cli};

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let code = match run(cli).await {
        Ok(code) => code,
        Err(failure) => {
            eprintln!("{}", failure.message);
            failure.exit_code
        }
    };
    std::process::exit(code);
}
