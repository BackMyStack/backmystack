use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    backmystack::cli::run().await
}
