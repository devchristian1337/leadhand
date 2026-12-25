//! The realtime model's side of a voice session: Gemini's Live API
//! (`BidiGenerateContent` over one WebSocket). What it is told and what it
//! says are turned into, and out of, its JSON here; nothing else in the voice
//! session knows the wire format.

use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::windows::io::{AsRawSocket, AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
use windows::Win32::Networking::WinSock::{
    FD_CLOSE, FD_READ, FD_WRITE, SOCKET, WSAEVENT, WSAEnumNetworkEvents, WSAEventSelect, WSANETWORKEVENTS,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::{HeaderValue, Uri};
use tungstenite::protocol::CloseFrame;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, HandshakeError, Message, WebSocket};

pub const DEFAULT_MODEL: &str = "gemini-live-1";
const DEFAULT_URL: &str =
    "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// The sample rates the API takes and gives: 16-bit mono PCM both ways.
pub const INPUT_RATE: u32 = 16_000;
pub const OUTPUT_RATE: u32 = 24_000;

const CONNECT_WITHIN: Duration = Duration::from_secs(8);
/// Bytes queued while the network stalls, before the link counts as lost.
const MOST_UNSENT: usize = 8 << 20;

/// Short commands by default. Speakers who pause can choose a longer gap.
pub const DONE_TALKING_MS: u32 = 300;

/// What a session is opened with.
#[derive(Debug, Clone)]
pub struct Setup {
    pub model: String,
    pub silence_ms: u32,
    pub instructions: String,
    /// A prebuilt voice's name; None for the model's own.
    pub voice: Option<String>,
    /// What the person most likely speaks, as it-IT. A hint: without it a few
    /// unclear Italian words were written down in Korean, and answered in it.
    pub language: Option<String>,
    pub functions: Vec<Value>,
}

impl Setup {
    /// The first message of a connection. `resume` carries on the conversation
    /// of an earlier one.
    pub fn message(&self, resume: Option<&str>) -> Value {
        let mut generation = json!({
            "responseModalities": ["AUDIO"],
            // On-screen text is what most questions are about.
            "mediaResolution": "MEDIA_RESOLUTION_HIGH"
            // No thinkingConfig: at any level above the default, gemini-live-1
            // says it will do something and then never sends the tool call
            // (seen with low and high, 21 December 2026).
        });
        if let Some(voice) = &self.voice {
            generation["speechConfig"] = json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } } });
        }
        let mut heard = json!({});
        if let Some(language) = &self.language {
            generation["speechConfig"]["languageCode"] = json!(language);
            heard["languageCodes"] = json!([language]);
        }
        let mut setup = json!({
            "model": format!("models/{}", self.model.trim_start_matches("models/")),
            "generationConfig": generation,
            "systemInstruction": { "parts": [{ "text": self.instructions }] },
            "inputAudioTranscription": heard,
            "outputAudioTranscription": {},
            "realtimeInputConfig": { "automaticActivityDetection": { "silenceDurationMs": self.silence_ms } },
            // Without compression a session with video ends after two minutes.
            "contextWindowCompression": { "slidingWindow": {} },
            "sessionResumption": resume.map_or(json!({}), |handle| json!({ "handle": handle }))
        });
        if !self.functions.is_empty() {
            setup["tools"] = json!([{ "functionDeclarations": self.functions }]);
        }
        json!({ "setup": setup })
    }
}

pub fn audio(samples: &[i16]) -> Value {
    let bytes: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
    let kind = format!("audio/pcm;rate={INPUT_RATE}");
    json!({ "realtimeInput": { "audio": { "data": BASE64.encode(bytes), "mimeType": kind } } })
}

/// The microphone went off: what was said so far is all there is.
pub fn audio_end() -> Value {
    json!({ "realtimeInput": { "audioStreamEnd": true } })
}

pub fn frame(jpeg: &[u8]) -> Value {
    json!({ "realtimeInput": { "video": { "data": BASE64.encode(jpeg), "mimeType": "image/jpeg" } } })
}

pub fn text(text: &str) -> Value {
    json!({ "realtimeInput": { "text": text } })
}

/// The outcomes of calls that were asked for together, in one message: the
/// model goes on after each message it gets, and would act on half of them.
pub fn tool_response(outcomes: &[(Call, Result<String, String>)]) -> Value {
    let responses = outcomes.iter().map(|(call, outcome)| {
        let response = match outcome {
            Ok(text) => json!({ "result": text }),
            Err(error) => json!({ "error": error }),
        };
        json!({ "id": call.id, "name": call.name, "response": response })
    });
    json!({ "toolResponse": { "functionResponses": responses.collect::<Vec<_>>() } })
}

/// A tool the model wants run.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The setup was accepted; input may follow.
    Ready,
    Audio(Vec<i16>),
    /// What the person said, in pieces.
    Heard(String),
    /// What the model says, in pieces.
    Said(String),
    /// The person spoke over the model: what is left of its audio is void.
    Interrupted,
    /// The model finished an utterance. `idle` when nothing more is coming:
    /// while it reasons or waits for a tool it may speak several times.
    TurnDone { idle: bool },
    Calls(Vec<Call>),
    Cancelled(Vec<String>),
    /// A later connection can carry on from here.
    Resumable(String),
    /// The server is about to close this connection.
    GoAway,
}

/// Everything one server message says, in the order it should be acted on.
pub fn parse(message: &str) -> Result<Vec<Event>, String> {
    let message: Value = serde_json::from_str(message).map_err(|error| format!("not JSON: {error}"))?;
    let mut events = Vec::new();
    let string = |value: &Value| value.as_str().unwrap_or_default().to_string();
    if message.get("setupComplete").is_some() {
        events.push(Event::Ready);
    }
    if let Some(content) = message.get("serverContent") {
        if content["interrupted"].as_bool() == Some(true) {
            events.push(Event::Interrupted);
        }
        if let Some(text) = content["inputTranscription"]["text"].as_str().filter(|text| !text.is_empty()) {
            events.push(Event::Heard(text.to_string()));
        }
        // One message can carry several parts, and a transcript beside them.
        for part in content["modelTurn"]["parts"].as_array().into_iter().flatten() {
            let blob = &part["inlineData"];
            if blob["mimeType"].as_str().is_some_and(|mime| mime.starts_with("audio/pcm")) {
                let bytes = BASE64
                    .decode(blob["data"].as_str().unwrap_or_default())
                    .map_err(|error| format!("unreadable audio: {error}"))?;
                let samples = bytes.chunks_exact(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
                events.push(Event::Audio(samples));
            }
        }
        if let Some(text) = content["outputTranscription"]["text"].as_str().filter(|text| !text.is_empty()) {
            events.push(Event::Said(text.to_string()));
        }
        if content["turnComplete"].as_bool() == Some(true) {
            events.push(Event::TurnDone { idle: content["interactionStatus"].as_str() != Some("IN_PROGRESS") });
        }
    }
    if let Some(calls) = message["toolCall"]["functionCalls"].as_array() {
        let calls = calls.iter().map(|call| Call {
            id: string(&call["id"]),
            // It once asked for " browser_press_key".
            name: string(&call["name"]).trim().to_string(),
            args: call.get("args").filter(|args| args.is_object()).cloned().unwrap_or(json!({})),
        });
        events.push(Event::Calls(calls.collect()));
    }
    if let Some(ids) = message["toolCallCancellation"]["ids"].as_array() {
        events.push(Event::Cancelled(ids.iter().map(string).collect()));
    }
    let update = &message["sessionResumptionUpdate"];
    if update["resumable"].as_bool() == Some(true)
        && let Some(handle) = update["newHandle"].as_str().filter(|handle| !handle.is_empty())
    {
        events.push(Event::Resumable(handle.to_string()));
    }
    if message.get("goAway").is_some() {
        events.push(Event::GoAway);
    }
    Ok(events)
}

/// Why a connection could not be made, or ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Closed {
    pub reason: String,
    /// The server refused what it was sent (a wrong key, an unknown model):
    /// trying again gives the same answer.
    pub refused: bool,
}

impl Closed {
    fn lost(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), refused: false }
    }

    fn refused(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), refused: true }
    }
}

/// Trying again every few seconds would only show "connecting" for hours.
const QUOTA: &str = "your Gemini key's quota is used up. Wait for it to renew, or turn on billing in Google AI Studio, \
then start again";

/// The endpoint: the API's own, or `COMPUTER_USE_VOICE_URL` (a proxy, a test
/// server). The key and the microphone go there, so it must be encrypted
/// unless it is on this computer.
fn endpoint(custom: Option<String>) -> Result<Uri, String> {
    let raw = custom.unwrap_or_else(|| DEFAULT_URL.into());
    let uri: Uri = raw.trim().parse().map_err(|error| format!("COMPUTER_USE_VOICE_URL is not a URL: {error}"))?;
    let local = matches!(uri.host(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match uri.scheme_str() {
        Some("wss") => Ok(uri),
        Some("ws") if local => Ok(uri),
        _ => Err("COMPUTER_USE_VOICE_URL must start with wss:// (ws:// only for this computer)".into()),
    }
}

/// A session waits on one manual-reset event. Local producers enqueue before
/// signalling it. WSAEnumNetworkEvents resets it *before* we drain both queues,
/// so a producer racing with the drain either gets consumed or wakes us again.
pub struct Wake(OwnedHandle);

impl Wake {
    pub fn new() -> Result<Self, String> {
        // SAFETY: CreateEventW returns a new, owned kernel handle.
        let handle = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| e.to_string())?;
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
    }

    pub fn signal(&self) {
        let _ = unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) };
    }

    fn event(&self) -> WSAEVENT {
        WSAEVENT(self.0.as_raw_handle() as isize)
    }

    pub fn attach(&self, link: &Link) -> Result<(), Closed> {
        // The socket is already nonblocking. Each renewed connection gets
        // registered anew and closing it removes the association.
        let mask = (FD_READ | FD_WRITE | FD_CLOSE) as i32;
        if unsafe { WSAEventSelect(link.raw(), Some(self.event()), mask) } != 0 {
            return Err(Closed::lost(io::Error::last_os_error().to_string()));
        }
        self.signal();
        Ok(())
    }

    pub fn wait(&self, link: &Link, timeout: Duration) -> Result<(), Closed> {
        let millis = timeout.as_nanos().div_ceil(1_000_000) as u32;
        let result = unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), millis) };
        let mut events = WSANETWORKEVENTS::default();
        if result == WAIT_FAILED || unsafe { WSAEnumNetworkEvents(link.raw(), self.event(), &mut events) } != 0 {
            return Err(Closed::lost(io::Error::last_os_error().to_string()));
        }
        Ok(())
    }
}

/// One connection to the model. After the handshake it never blocks: `poll`
/// returns what has arrived, and what cannot be sent yet is kept.
pub struct Link {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
}

impl Link {
    fn raw(&self) -> SOCKET {
        let stream = match self.socket.get_ref() {
            MaybeTlsStream::Plain(stream) => stream,
            MaybeTlsStream::NativeTls(stream) => stream.get_ref(),
            _ => unreachable!("checked on open"),
        };
        SOCKET(stream.as_raw_socket() as usize)
    }

    pub fn open(key: &str) -> Result<Self, Closed> {
        Self::open_at(endpoint(crate::identity::env_var("VOICE_URL")).map_err(Closed::refused)?, key)
    }

    pub fn open_at(uri: Uri, key: &str) -> Result<Self, Closed> {
        let host = uri.host().unwrap_or_default().trim_matches(['[', ']']).to_string();
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("ws") { 80 } else { 443 });
        let mut request = uri.into_client_request().map_err(|error| Closed::refused(error.to_string()))?;
        // In a header, as Google's own SDK does, so it is in no URL or log.
        let mut value =
            HeaderValue::from_str(key).map_err(|_| Closed::refused("the API key has characters no key has"))?;
        value.set_sensitive(true);
        request.headers_mut().insert("x-goog-api-key", value);

        let stream = connect(&host, port)?;
        let config = tungstenite::protocol::WebSocketConfig::default().max_write_buffer_size(MOST_UNSENT);
        match tungstenite::client_tls_with_config(request, stream, Some(config), None) {
            Ok((socket, _)) => {
                let tcp = match socket.get_ref() {
                    MaybeTlsStream::Plain(stream) => stream,
                    MaybeTlsStream::NativeTls(stream) => stream.get_ref(),
                    _ => return Err(Closed::lost("unexpected kind of connection")),
                };
                tcp.set_nonblocking(true).map_err(|error| Closed::lost(error.to_string()))?;
                Ok(Self { socket })
            }
            Err(HandshakeError::Failure(Error::Http(response))) => {
                let status = response.status();
                if status.as_u16() == 429 {
                    return Err(Closed::refused(QUOTA));
                }
                let detail = response
                    .body()
                    .as_deref()
                    .and_then(|body| serde_json::from_slice::<Value>(body).ok())
                    .and_then(|body| body["error"]["message"].as_str().map(str::to_string))
                    .unwrap_or_default();
                Err(Closed {
                    reason: format!("the server answered {status} {detail}").trim().to_string(),
                    refused: status.is_client_error(),
                })
            }
            Err(HandshakeError::Failure(error)) => Err(Closed::lost(error.to_string())),
            Err(HandshakeError::Interrupted(_)) => Err(Closed::lost("the server did not answer in time")),
        }
    }

    pub fn send(&mut self, message: &Value) -> Result<(), Closed> {
        settle(self.socket.write(Message::text(message.to_string())))?;
        settle(self.socket.flush())
    }

    /// What has arrived since the last call. An error says the connection is
    /// over; events that came before it were already returned.
    pub fn poll(&mut self) -> Result<Vec<Event>, Closed> {
        let mut events = Vec::new();
        loop {
            // The Live API sends its JSON in binary frames.
            let text = match self.socket.read() {
                Ok(Message::Text(text)) => text.to_string(),
                Ok(Message::Binary(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                Ok(Message::Close(frame)) => return Err(closed_by_server(frame)),
                Ok(_) => continue,
                Err(Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => break,
                // Said again on the next call, once these events were handled.
                Err(_) if !events.is_empty() => return Ok(events),
                Err(error) => return Err(Closed::lost(error.to_string())),
            };
            match parse(&text) {
                Ok(parsed) => events.extend(parsed),
                Err(error) => eprintln!("leadhand: voice: skipped a message: {error}"),
            }
        }
        settle(self.socket.flush())?;
        Ok(events)
    }

    /// Say goodbye, so the server ends the session now instead of timing out.
    pub fn close(mut self) {
        let _ = self.socket.close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() }));
        let _ = self.socket.flush();
    }
}

fn connect(host: &str, port: u16) -> Result<TcpStream, Closed> {
    let addresses =
        (host, port).to_socket_addrs().map_err(|error| Closed::lost(format!("cannot find {host}: {error}")))?;
    let mut last = Closed::lost(format!("cannot reach {host}"));
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_WITHIN) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(CONNECT_WITHIN));
                let _ = stream.set_write_timeout(Some(CONNECT_WITHIN));
                return Ok(stream);
            }
            Err(error) => last = Closed::lost(format!("cannot reach {host}: {error}")),
        }
    }
    Err(last)
}

/// Queued but not sent yet is no error.
fn settle(outcome: Result<(), Error>) -> Result<(), Closed> {
    match outcome {
        Ok(()) => Ok(()),
        Err(Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
        Err(Error::WriteBufferFull(_)) => Err(Closed::lost("the network is too slow to keep up")),
        Err(error) => Err(Closed::lost(error.to_string())),
    }
}

fn closed_by_server(frame: Option<CloseFrame>) -> Closed {
    let Some(frame) = frame else { return Closed::lost("the server closed the connection") };
    let code = u16::from(frame.code);
    if frame.reason.contains("exceeded your current quota") {
        return Closed::refused(QUOTA);
    }
    let reason = if frame.reason.is_empty() { "no reason given".to_string() } else { frame.reason.to_string() };
    Closed {
        // 1007 is a message it could not accept; 1008 a key, model or region
        // it does not serve, and also a session that was idle for two minutes.
        refused: code == 1007 || (code == 1008 && !reason.contains("inactivity")),
        reason: format!("the server closed the session ({code}): {reason}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup {
            model: DEFAULT_MODEL.into(),
            silence_ms: DONE_TALKING_MS,
            instructions: "Help.".into(),
            voice: None,
            language: None,
            functions: vec![json!({ "name": "click" })],
        }
    }

    #[test]
    fn the_setup_asks_for_speech_transcripts_and_a_session_that_lasts() {
        let message = setup().message(None);
        let sent = &message["setup"];
        assert_eq!(sent["model"], "models/gemini-live-1");
        assert_eq!(sent["generationConfig"]["responseModalities"], json!(["AUDIO"]));
        assert!(sent["generationConfig"].get("thinkingConfig").is_none(), "it stops the tool calls");
        assert!(sent["generationConfig"].get("speechConfig").is_none());
        assert_eq!(sent["contextWindowCompression"], json!({ "slidingWindow": {} }));
        assert_eq!(sent["sessionResumption"], json!({}));
        assert_eq!(sent["realtimeInputConfig"]["automaticActivityDetection"], json!({ "silenceDurationMs": 300 }), "the rest is the server's");
        assert_eq!(sent["tools"][0]["functionDeclarations"][0]["name"], "click");
        assert_eq!(sent["inputAudioTranscription"], json!({}));
        let resumed = Setup { voice: Some("Puck".into()), functions: Vec::new(), language: Some("it-IT".into()), ..setup() }.message(Some("h1"));
        let sent = &resumed["setup"];
        assert_eq!(sent["sessionResumption"]["handle"], "h1");
        assert_eq!(sent["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"], "Puck");
        // What it hears and how it speaks each take the language by themselves.
        assert_eq!(sent["generationConfig"]["speechConfig"]["languageCode"], "it-IT");
        assert_eq!(sent["inputAudioTranscription"], json!({ "languageCodes": ["it-IT"] }));
        assert!(sent.get("tools").is_none());
    }

    #[test]
    fn audio_goes_out_and_comes_back_as_little_endian_pcm() {
        let sent = audio(&[1, -2]);
        assert_eq!(sent["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=16000");
        let bytes = BASE64.decode(sent["realtimeInput"]["audio"]["data"].as_str().unwrap()).unwrap();
        assert_eq!(bytes, [1, 0, 0xfe, 0xff]);
        let blob = json!({ "mimeType": "audio/pcm;rate=24000", "data": BASE64.encode(bytes) });
        let events = parse(
            &json!({ "serverContent": {
                "modelTurn": { "parts": [{ "inlineData": blob }] },
                "outputTranscription": { "text": "Ciao" }
            } })
            .to_string(),
        )
        .unwrap();
        assert_eq!(events, [Event::Audio(vec![1, -2]), Event::Said("Ciao".into())]);
    }

    #[test]
    fn a_turn_is_over_only_when_no_more_is_coming() {
        let done = |content: Value| parse(&json!({ "serverContent": content }).to_string()).unwrap();
        assert_eq!(done(json!({ "turnComplete": true })), [Event::TurnDone { idle: true }]);
        assert_eq!(done(json!({ "turnComplete": true, "interactionStatus": "IDLE" })), [Event::TurnDone { idle: true }]);
        assert_eq!(
            done(json!({ "turnComplete": true, "interactionStatus": "IN_PROGRESS" })),
            [Event::TurnDone { idle: false }]
        );
        assert_eq!(done(json!({ "interrupted": true })), [Event::Interrupted]);
    }

    #[test]
    fn tool_calls_cancellations_and_session_news_are_read() {
        let events = parse(
            r#"{"toolCall":{"functionCalls":[{"id":"1","name":"click","args":{"element_id":"e3"}},{"id":"2","name":" list_apps "}]}}"#,
        )
        .unwrap();
        assert_eq!(
            events,
            [Event::Calls(vec![
                Call { id: "1".into(), name: "click".into(), args: json!({ "element_id": "e3" }) },
                Call { id: "2".into(), name: "list_apps".into(), args: json!({}) },
            ])]
        );
        assert_eq!(parse(r#"{"toolCallCancellation":{"ids":["1"]}}"#).unwrap(), [Event::Cancelled(vec!["1".into()])]);
        let update = r#"{"sessionResumptionUpdate":{"newHandle":"h","resumable":true}}"#;
        assert_eq!(parse(update).unwrap(), [Event::Resumable("h".into())]);
        assert_eq!(parse(r#"{"sessionResumptionUpdate":{"newHandle":"","resumable":false}}"#).unwrap(), []);
        assert_eq!(parse(r#"{"goAway":{"timeLeft":"50s"}}"#).unwrap(), [Event::GoAway]);
        assert_eq!(parse(r#"{"usageMetadata":{"totalTokenCount":5}}"#).unwrap(), []);
        assert!(parse("nope").is_err());
    }

    #[test]
    fn the_key_only_travels_encrypted_or_on_this_computer() {
        assert!(endpoint(None).is_ok());
        assert!(endpoint(Some("ws://127.0.0.1:9000/live".into())).is_ok());
        assert!(endpoint(Some("ws://example.com/live".into())).unwrap_err().contains("wss://"));
        assert!(endpoint(Some("https://example.com".into())).is_err());
    }

    #[test]
    fn a_refusal_is_told_from_a_lost_connection() {
        let closed = |code: u16, reason: &str| {
            closed_by_server(Some(CloseFrame { code: CloseCode::from(code), reason: reason.to_string().into() }))
        };
        assert!(closed(1007, "Request contains an invalid argument.").refused);
        assert!(closed(1008, "API key not valid.").refused);
        assert!(!closed(1008, "Session closed due to client inactivity.").refused);
        assert!(!closed(1011, "Internal error").refused);
        let quota = closed(1011, "You exceeded your current quota, please check your plan and billing details.");
        assert!(quota.refused && quota.reason.contains("quota is used up"));
        assert!(!closed_by_server(None).refused);
    }
}
