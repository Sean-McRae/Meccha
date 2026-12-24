//! Transcription on a server the person chose in their own config: OpenAI's
//! `POST /audio/transcriptions`, which local servers offer as well. Nothing
//! is sent anywhere unless `voice.server` is set there.

use std::time::Duration;

use super::error::{ErrorKind, VoiceError};
use super::features::RATE;
use super::live::Listener;
use super::model::Error;
use super::settings::Server;
use super::{download, env, Word};

fn settings(message: impl Into<String>) -> VoiceError {
    VoiceError::new(ErrorKind::Settings, message, "Correct \"voice\": { \"server\": … } in your config.json, or remove it to transcribe on this machine")
}

/// Whether the settings can work, without contacting anything.
pub fn check(server: &Server) -> Result<(), VoiceError> {
    let url = url::Url::parse(&server.url).map_err(|e| settings(format!("The transcription server's url is not valid ({e})")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(settings("The transcription server's url must start with http:// or https://"));
    }
    if server.model.trim().is_empty() {
        return Err(settings("The transcription server needs a \"model\""));
    }
    match &server.key_env {
        Some(name) if env::var(name).is_none() => Err(settings(format!("The variable {name}, which holds the transcription server's key, is not set"))),
        _ => Ok(()),
    }
}

pub struct Remote {
    server: Server,
    language: Option<String>,
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
}

impl Remote {
    pub fn new(server: &Server, language: Option<String>) -> Result<Remote, VoiceError> {
        check(server)?;
        let failed = |e: &dyn std::fmt::Display| VoiceError::new(ErrorKind::Server, format!("The transcription client could not start ({e})"), "Try again");
        Ok(Remote {
            server: server.clone(),
            language,
            runtime: tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| failed(&e))?,
            // A redirect could carry the recording to another host.
            client: download::client_builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(120))
                .build()
                .map_err(|e| failed(&e))?,
        })
    }

    async fn ask(&self, sound: &[f32]) -> Result<String, VoiceError> {
        let url = format!("{}/audio/transcriptions", self.server.url.trim_end_matches('/'));
        let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        let failed = |why: String| {
            VoiceError::new(ErrorKind::Server, format!("The transcription server {host} failed ({why})"), "Check that it runs and its settings, or remove \"server\" from the voice settings to transcribe on this machine")
        };
        let boundary = format!("meccha-{}", uuid::Uuid::new_v4().simple());
        let mut request = self
            .client
            .post(&url)
            .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
            .body(self.form(&boundary, sound));
        if let Some(key) = self.server.key_env.as_deref().and_then(env::var) {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.map_err(|e| failed(e.without_url().to_string()))?;
        let status = response.status();
        let body = response.text().await.map_err(|e| failed(e.without_url().to_string()))?;
        if !status.is_success() {
            let said = serde_json::from_str::<serde_json::Value>(&body).ok().and_then(|v| Some(v.pointer("/error/message")?.as_str()?.to_string()));
            return Err(failed(said.map_or_else(|| format!("HTTP {}", status.as_u16()), |said| format!("HTTP {}: {said}", status.as_u16()))));
        }
        let answer: serde_json::Value = serde_json::from_str(&body).map_err(|_| failed("its answer is not JSON".into()))?;
        answer["text"].as_str().map(str::to_string).ok_or_else(|| failed("its answer has no text".into()))
    }

    fn form(&self, boundary: &str, sound: &[f32]) -> Vec<u8> {
        let mut fields = vec![("model", self.server.model.as_str()), ("response_format", "json")];
        fields.extend(self.language.as_deref().map(|l| ("language", l)));
        let mut form = Vec::with_capacity(sound.len() * 2 + 1024);
        for (name, value) in fields {
            form.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").bytes());
        }
        form.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n").bytes());
        form.extend(wav(sound));
        form.extend(format!("\r\n--{boundary}--\r\n").bytes());
        form
    }
}

/// 16-bit mono WAV, in memory only.
fn wav(sound: &[f32]) -> Vec<u8> {
    let bytes = sound.len() as u32 * 2;
    let mut out = Vec::with_capacity(bytes as usize + 44);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend((RATE as u32).to_le_bytes());
    out.extend((RATE as u32 * 2).to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend(bytes.to_le_bytes());
    out.extend(sound.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
    out
}

impl Listener for Remote {
    fn transcribe(&mut self, sound: &[f32], _: &[bool]) -> Result<Vec<Word>, Error> {
        let text = self.runtime.block_on(self.ask(sound))?;
        // Joined, the words are the text again, with a space before it like
        // the model on this machine writes.
        let words = text.split_whitespace().map(|w| Word { text: format!(" {w}"), confidence: None });
        Ok(words.collect())
    }

    fn live(&self) -> bool {
        self.server.live
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    fn answer(reply: &'static str) -> (Server, std::thread::JoinHandle<Vec<u8>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let (mut request, mut buffer) = (Vec::new(), [0; 4096]);
            while !request.ends_with(b"--\r\n") {
                let n = socket.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..n]);
            }
            write!(socket, "{reply}").unwrap();
            request
        });
        (Server { url, model: "whisper-1".into(), ..Server::default() }, seen)
    }

    #[test]
    fn a_clip_is_sent_and_the_text_comes_back() {
        let (server, seen) = answer("HTTP/1.1 200 OK\r\nContent-Length: 23\r\n\r\n{\"text\":\"Hello, world\"}");
        let mut remote = Remote::new(&server, Some("en".into())).unwrap();
        assert!(!remote.live());
        let words = remote.transcribe(&[0.5; 1600], &[]).unwrap();
        assert_eq!(words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), [" Hello,", " world"]);
        let seen = String::from_utf8_lossy(&seen.join().unwrap()).into_owned();
        assert!(seen.starts_with("POST /v1/audio/transcriptions HTTP/1.1"), "{seen}");
        assert!(seen.contains("name=\"language\"\r\n\r\nen\r\n") && seen.contains("RIFF"));
        assert!(!seen.to_lowercase().contains("authorization"));
    }

    #[test]
    fn a_refusal_says_who_and_why() {
        let (server, _seen) = answer("HTTP/1.1 401 Unauthorized\r\nContent-Length: 31\r\n\r\n{\"error\":{\"message\":\"No key.\"}}");
        let error = Remote::new(&server, None).unwrap().transcribe(&[0.0; 160], &[]).unwrap_err().to_string();
        assert!(error.contains("127.0.0.1") && error.contains("HTTP 401: No key."), "{error}");
    }

    #[test]
    fn settings_that_cannot_work_are_told_before_recording() {
        let server = |url: &str, model: &str| Server { url: url.into(), model: model.into(), ..Server::default() };
        assert!(check(&server("http://localhost:8000/v1", "whisper")).is_ok());
        for wrong in [server("localhost", "m"), server("file:///tmp", "m"), server("https://x.example/v1", " ")] {
            assert_eq!(check(&wrong).unwrap_err().kind, ErrorKind::Settings);
        }
        let keyed = Server { key_env: Some("MECCHA_TEST_NO_SUCH_KEY".into()), ..server("https://x.example", "m") };
        assert!(check(&keyed).unwrap_err().message.contains("MECCHA_TEST_NO_SUCH_KEY"));
    }
}
