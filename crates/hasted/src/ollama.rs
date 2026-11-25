//! The local model behind the AI helpers: [Ollama](https://ollama.com), nothing leaves the
//! machine. One small model (`gemma3:4b` by default) answers every draft, rewrite and TODO.
//!
//! Memory: nothing stays loaded. A [`Session`] starts `ollama serve` only if none is running
//! (one model, one request at a time, a 4096-token context), every request unloads the model at
//! once (`keep_alive` 0), and dropping the session stops the server it started.
use haste_core::ai::AiOutcome;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SERVER_START_TIMEOUT: Duration = Duration::from_secs(20);
/// A request may take this long (the first one also loads the model).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(100);
/// curl's exit code for "operation timed out".
const CURL_TIMEOUT: i32 = 28;
const HOST: &str = "127.0.0.1:11434";
/// Where Homebrew puts `ollama` on Apple silicon and on Intel Macs.
pub const CANDIDATE_PATHS: [&str; 2] = ["/opt/homebrew/bin/ollama", "/usr/local/bin/ollama"];
/// The context window every request gets; the prompt budget must leave room for the answer.
const CONTEXT_TOKENS: u32 = 4096;

#[derive(Debug, Clone)]
pub struct Ollama {
    program: PathBuf,
    model: String,
}

impl Ollama {
    /// `path` is the `ollama` program; when it is not there the usual Homebrew places are tried.
    #[must_use]
    pub fn new(path: &str, model: &str) -> Self {
        let program = std::iter::once(PathBuf::from(path))
            .chain(CANDIDATE_PATHS.iter().map(PathBuf::from))
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from(path));
        Self {
            program,
            model: model.to_owned(),
        }
    }

    /// Is the program installed (a model that is not pulled shows as a failed call)?
    #[must_use]
    pub fn installed(&self) -> bool {
        self.program.is_file() && !self.model.trim().is_empty()
    }

    /// Get a server to talk to: the running one, or one started here and stopped at the end.
    #[must_use]
    pub fn session(&self) -> Option<Session> {
        let mut session = Session {
            program: self.program.clone(),
            model: self.model.clone(),
            child: None,
        };
        if session.server_up() {
            return Some(session);
        }
        let child = Command::new(&self.program)
            .arg("serve")
            .env("OLLAMA_MAX_LOADED_MODELS", "1")
            .env("OLLAMA_NUM_PARALLEL", "1")
            .env("OLLAMA_KEEP_ALIVE", "0s")
            .env("OLLAMA_CONTEXT_LENGTH", CONTEXT_TOKENS.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        // from here the session owns the child, so a failed start still stops it
        session.child = Some(child);
        let deadline = Instant::now() + SERVER_START_TIMEOUT;
        while Instant::now() < deadline {
            if session.server_up() {
                return Some(session);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        None
    }
}

/// A running Ollama, stopped again when this is dropped (if it was started for the session).
pub struct Session {
    program: PathBuf,
    model: String,
    child: Option<Child>,
}

impl Session {
    fn server_up(&self) -> bool {
        Command::new(&self.program)
            .arg("list")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// One chat request. `schema` (a JSON Schema) forces structured output. The text goes in
    /// through stdin only, never in the arguments of a process.
    ///
    /// # Errors
    /// `Timeout` when the request ran too long, `Error` for any other failure.
    pub fn complete(
        &self,
        system: &str,
        user: &str,
        schema: Option<&str>,
        max_tokens: u32,
    ) -> Result<String, AiOutcome> {
        use std::io::{Read, Write};
        let mut body = serde_json::json!({
            "model": self.model,
            "stream": false,
            "keep_alive": 0,
            "options": {"num_ctx": CONTEXT_TOKENS, "num_predict": max_tokens, "temperature": 0.4},
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
        });
        if let Some(schema) = schema {
            body["format"] = serde_json::from_str(schema).map_err(|_| AiOutcome::Error)?;
        }
        let input = serde_json::to_vec(&body).map_err(|_| AiOutcome::Error)?;
        let max_time = REQUEST_TIMEOUT.as_secs().to_string();
        let mut child = Command::new("curl")
            .args(["-sS", "-f", "--max-time", &max_time, "-X", "POST"])
            .args(["-H", "Content-Type: application/json", "-d", "@-"])
            .arg(format!("http://{HOST}/api/chat"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| AiOutcome::Unavailable)?;
        let mut stdin = child.stdin.take().ok_or(AiOutcome::Error)?;
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let mut stdout = child.stdout.take().ok_or(AiOutcome::Error)?;
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.by_ref().take(256 * 1024).read_to_end(&mut out);
            out
        });
        let status = child.wait().map_err(|_| AiOutcome::Error)?;
        let _ = writer.join();
        let out = reader.join().map_err(|_| AiOutcome::Error)?;
        if !status.success() {
            return Err(if status.code() == Some(CURL_TIMEOUT) {
                AiOutcome::Timeout
            } else {
                AiOutcome::Error
            });
        }
        let reply: serde_json::Value =
            serde_json::from_slice(&out).map_err(|_| AiOutcome::Error)?;
        let text = reply["message"]["content"]
            .as_str()
            .ok_or(AiOutcome::Error)?
            .trim()
            .to_owned();
        if text.is_empty() {
            Err(AiOutcome::Error)
        } else {
            Ok(text)
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        } else {
            // a server that was already running stays, but this model leaves memory now
            let _ = Command::new(&self.program)
                .args(["stop", &self.model])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_program_or_an_empty_model_is_not_installed() {
        let none = Ollama {
            program: PathBuf::from("/nonexistent/ollama-x"),
            model: "m".into(),
        };
        assert!(!none.installed());
        let empty = Ollama {
            program: PathBuf::from("/bin/ls"),
            model: " ".into(),
        };
        assert!(!empty.installed());
    }
}
