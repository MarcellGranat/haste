//! Prints the text of the newest sent mail as JSON lines (`{"from": …, "text": …}`), for a local
//! program that looks for the user's personal data (`scripts/secrets-from-mail.py`). Read-only
//! (`gmail.readonly` is enough); nothing is stored and nothing leaves this Mac but the Gmail
//! requests themselves. Pipe it, do not print it to a screen.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use haste_connector_gmail::keychain::KeychainStore;
use haste_connector_gmail::{GmailConfig, GmailConnector};

const DEFAULT_COUNT: usize = 150;

fn fail(message: &str) -> ExitCode {
    eprintln!("haste-gmail-sent: {message}");
    ExitCode::FAILURE
}

fn home() -> PathBuf {
    std::env::var_os("HASTE_HOME").map_or_else(
        || {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join("Library/Application Support/haste")
        },
        PathBuf::from,
    )
}

#[tokio::main]
async fn main() -> ExitCode {
    let count = std::env::args()
        .skip_while(|a| a != "--count")
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(DEFAULT_COUNT);
    let config = match GmailConfig::load(&home()) {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    let connector = GmailConnector::from_config(&config, Arc::new(KeychainStore));
    match connector.sent_texts(count).await {
        Ok(messages) => {
            for (from, text) in messages {
                println!("{}", serde_json::json!({ "from": from, "text": text }));
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(&format!("{e:?}")),
    }
}
