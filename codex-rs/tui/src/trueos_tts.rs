//! Native TRUEOS read-aloud for reasoning summaries and public replies.
//! Model inference and pronunciation belong to the speech Blueprint, not Codex.
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
#[cfg(not(test))]
use std::time::Duration;

use pulldown_cmark::Event;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;
use pulldown_cmark::TagEnd;
use serde::Deserialize;
use tokio::sync::mpsc;
use unicode_segmentation::UnicodeSegmentation;

const SERVICE_ENDPOINT: &str = "http://127.0.0.1:9773";
const SERVICE_PROTOCOL: &str = "ptts-v1";
const LAUNCH_COMMAND: &str = "launch --headless ptts\n";
const MAX_TEXT_BYTES: usize = 16 * 1024;
const OPENING_BUFFER_BYTES: usize = 1024;
const QUEUED_TEXT_WARNING_BYTES: usize = 1024;
const REMEMBERED_TURNS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SpeechPhase {
    Thought,
    Talk,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TurnKey {
    thread: String,
    turn: String,
}
impl TurnKey {
    fn new(thread: &str, turn: &str) -> Self {
        Self {
            thread: thread.to_owned(),
            turn: turn.to_owned(),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum QueuedSpeech {
    Speech {
        thread: String,
        turn: String,
        phase: SpeechPhase,
        text: String,
    },
    TurnDone {
        thread: String,
        turn: String,
    },
}
impl QueuedSpeech {
    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::Speech { text, .. } => Some(text),
            Self::TurnDone { .. } => None,
        }
    }
}

struct QueuedTurn {
    key: TurnKey,
    done: bool,
}

#[derive(Default)]
struct CueLedger {
    turns: VecDeque<DeliveredTurn>,
}
#[derive(Default)]
enum IntroState {
    #[default]
    Available,
    AwaitingResponse,
    // Audible PCM or an ambiguous request outcome consumes the intro.
    Consumed,
}
struct DeliveredTurn {
    key: TurnKey,
    thought: IntroState,
    talk: IntroState,
    talk_succeeded: bool,
    turn_cues: bool,
    done: bool,
}
impl CueLedger {
    fn entry(&mut self, key: TurnKey) -> &mut DeliveredTurn {
        let index = match self.turns.iter().position(|entry| entry.key == key) {
            Some(index) => index,
            None => {
                if self.turns.len() == REMEMBERED_TURNS {
                    self.turns.pop_front();
                }
                self.turns.push_back(DeliveredTurn {
                    key,
                    thought: IntroState::default(),
                    talk: IntroState::default(),
                    talk_succeeded: false,
                    turn_cues: false,
                    done: false,
                });
                self.turns.len() - 1
            }
        };
        &mut self.turns[index]
    }

    fn speech_body(
        &mut self,
        key: TurnKey,
        phase: SpeechPhase,
        text: &str,
        turn_cues: bool,
    ) -> serde_json::Value {
        let entry = self.entry(key);
        let (state, cue) = match phase {
            SpeechPhase::Thought => (&mut entry.thought, "startthink"),
            SpeechPhase::Talk => (&mut entry.talk, "starttalk"),
        };
        let mut body = serde_json::json!({ "text": text });
        if matches!(state, IntroState::Available) {
            if turn_cues {
                body["intro"] = cue.into();
            }
            *state = IntroState::AwaitingResponse;
        }
        // Record the attempt before POST: an ambiguous transport failure must not
        // cause a subsequent request to replay a possibly accepted intro.
        body
    }

    fn speech_response(
        &mut self,
        key: TurnKey,
        phase: SpeechPhase,
        turn_cues: bool,
        audio_ms: u64,
    ) {
        let entry = self.entry(key);
        let state = match phase {
            SpeechPhase::Thought => &mut entry.thought,
            SpeechPhase::Talk => &mut entry.talk,
        };
        if audio_ms > 0 {
            *state = IntroState::Consumed;
        } else if matches!(state, IntroState::AwaitingResponse) {
            // PTTS explicitly confirms that no speech (and no intro) played.
            *state = IntroState::Available;
        }
        if phase == SpeechPhase::Talk {
            entry.talk_succeeded |= audio_ms > 0;
            entry.turn_cues = turn_cues;
        }
    }

    fn request_failed(&mut self, key: TurnKey, phase: SpeechPhase) {
        let entry = self.entry(key);
        match phase {
            SpeechPhase::Thought => entry.thought = IntroState::Consumed,
            SpeechPhase::Talk => {
                entry.talk = IntroState::Consumed;
                entry.talk_succeeded = false;
            }
        }
    }

    fn talk_failed(&mut self, key: TurnKey) {
        self.entry(key).talk_succeeded = false;
    }

    fn take_done(&mut self, key: &TurnKey) -> bool {
        let Some(entry) = self.turns.iter_mut().find(|entry| &entry.key == key) else {
            return false;
        };
        if entry.done {
            return false;
        }
        entry.done = true;
        entry.talk_succeeded && entry.turn_cues
    }
}

/// Preserve prose and link labels; omit code blocks, raw HTML and image URLs.
/// Number expansion and pronunciation stay in Pocket TTS.
fn speech_text(markdown: &str) -> Option<String> {
    let mut out = String::new();
    let mut skip = 0usize;
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::Image { .. }) => skip += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Image) => {
                skip = skip.saturating_sub(1);
                out.push(' ');
            }
            _ if skip != 0 => {}
            Event::Text(text) | Event::Code(text) => out.push_str(&text),
            Event::SoftBreak
            | Event::HardBreak
            | Event::Rule
            | Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item) => out.push(' '),
            _ => {}
        }
        if out.len() > MAX_TEXT_BYTES {
            return None;
        }
    }
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

fn first_complete_sentence(text: &str, at_boundary: bool) -> Option<&str> {
    let sentence = text.split_sentence_bounds().next()?.trim_end();
    // A trailing period in a delta can still become part of a decimal or filename.
    let ends_with_punctuation = sentence
        .trim_end_matches(['"', '\'', '”', '’', ')', ']', '»'])
        .ends_with(['.', '!', '?', '。', '！', '？', '…']);
    (ends_with_punctuation && (at_boundary || sentence.len() < text.trim_end().len()))
        .then_some(sentence)
}

#[derive(Default)]
struct SummarySpeech {
    item_id: String,
    buffer: Option<String>,
}

impl SummarySpeech {
    fn sentence(&mut self, item_id: &str, delta: &str, at_boundary: bool) -> Option<String> {
        if self.item_id != item_id {
            self.item_id = item_id.to_owned();
            self.buffer = Some(String::new());
        }
        let buffer = self.buffer.as_mut()?;
        if delta.len() > MAX_TEXT_BYTES - buffer.len() {
            self.buffer = None;
            return None;
        }
        buffer.push_str(delta);

        let text = speech_text(buffer)?;
        let sentence = first_complete_sentence(&text, at_boundary)?;
        self.buffer = None;
        Some(sentence.to_owned())
    }

    fn finish(&mut self, item_id: &str, parts: &[String]) -> Option<String> {
        if self.item_id == item_id && self.buffer.is_none() {
            return None;
        }
        self.item_id = item_id.to_owned();
        self.buffer = None;
        parts.iter().find_map(|part| {
            let text = speech_text(part)?;
            first_complete_sentence(&text, /*at_boundary*/ true).map(str::to_owned)
        })
    }
}

struct AnswerOpening {
    thread: String,
    turn: String,
    item: String,
    markdown: String,
    spoken: Option<String>,
}

impl AnswerOpening {
    fn push(&mut self, delta: &str) -> Option<String> {
        if self.spoken.is_some() || self.markdown.len() == OPENING_BUFFER_BYTES {
            return None;
        }
        let room = OPENING_BUFFER_BYTES - self.markdown.len();
        self.markdown
            .push_str(&delta[..delta.floor_char_boundary(room)]);
        let markdown = self.markdown.trim_start_matches(['\r', '\n']);
        let sentence = first_complete_sentence(markdown, /*at_boundary*/ false)?;
        // Only start early for plain prose. Incomplete Markdown (including links,
        // directives and code) can change meaning when later text arrives.
        if !markdown[sentence.len()..].starts_with(char::is_whitespace)
            || !sentence.starts_with(char::is_alphabetic)
            || sentence.contains(['\n', '\r', '`', '[', ']', '<', '>', '*', '_', '&', '\\'])
        {
            return None;
        }
        let text = speech_text(sentence)?;
        self.spoken = Some(text.clone());
        Some(text)
    }
}

pub(crate) struct ReadAloud {
    queue: mpsc::UnboundedSender<QueuedSpeech>,
    pending_bytes: Arc<AtomicUsize>,
    last: Option<(String, String, String)>,
    summary: SummarySpeech,
    summary_turn: Option<TurnKey>,
    opening: Option<AnswerOpening>,
    queued_turns: VecDeque<QueuedTurn>,
}
impl ReadAloud {
    pub(crate) fn channel() -> (Self, mpsc::UnboundedReceiver<QueuedSpeech>) {
        let (queue, rx) = mpsc::unbounded_channel();
        (
            Self {
                queue,
                pending_bytes: Arc::new(AtomicUsize::new(0)),
                last: None,
                summary: SummarySpeech::default(),
                summary_turn: None,
                opening: None,
                queued_turns: VecDeque::new(),
            },
            rx,
        )
    }

    pub(crate) fn new() -> Self {
        let (reader, rx) = Self::channel();
        #[cfg(not(test))]
        tokio::spawn(worker(rx, Arc::clone(&reader.pending_bytes)));
        // Speech tests inject their own receiver, keeping other widget tests offline.
        #[cfg(test)]
        drop(rx);
        reader
    }

    #[cfg(test)]
    pub(crate) fn has_test_receiver(&self) -> bool {
        !self.queue.is_closed()
    }

    fn summary_turn(&mut self, thread: &str, turn: &str) {
        let key = TurnKey::new(thread, turn);
        if self.summary_turn.as_ref() != Some(&key) {
            self.summary = SummarySpeech::default();
            self.summary_turn = Some(key);
        }
    }

    pub(crate) fn speak_summary(
        &mut self,
        thread: &str,
        turn: &str,
        item: &str,
        delta: &str,
        at_boundary: bool,
    ) {
        self.summary_turn(thread, turn);
        if let Some(sentence) = self.summary.sentence(item, delta, at_boundary) {
            self.enqueue(thread, turn, SpeechPhase::Thought, sentence);
        }
    }

    pub(crate) fn finish_summary(
        &mut self,
        thread: &str,
        turn: &str,
        item: &str,
        parts: &[String],
    ) {
        self.summary_turn(thread, turn);
        if let Some(sentence) = self.summary.finish(item, parts) {
            self.enqueue(thread, turn, SpeechPhase::Thought, sentence);
        }
    }

    pub(crate) fn start_answer(&mut self, thread: &str, turn: &str, item: &str, text: &str) {
        if self.opening.as_ref().is_some_and(|opening| {
            opening.thread == thread && opening.turn == turn && opening.item == item
        }) || self
            .last
            .as_ref()
            .is_some_and(|(last_thread, last_turn, last_item)| {
                last_thread == thread && last_turn == turn && last_item == item
            })
        {
            return;
        }
        self.opening = Some(AnswerOpening {
            thread: thread.to_owned(),
            turn: turn.to_owned(),
            item: item.to_owned(),
            markdown: String::new(),
            spoken: None,
        });
        self.answer_delta(thread, turn, item, text);
    }

    pub(crate) fn answer_delta(&mut self, thread: &str, turn: &str, item: &str, delta: &str) {
        if let Some(opening) = self.opening.as_mut()
            && opening.thread == thread
            && opening.turn == turn
            && opening.item == item
            && let Some(sentence) = opening.push(delta)
        {
            self.enqueue(thread, turn, SpeechPhase::Talk, sentence);
        }
    }

    pub(crate) fn speak(&mut self, thread: &str, turn: &str, item: &str, text: &str) {
        let identity = (thread.to_owned(), turn.to_owned(), item.to_owned());
        if self.last.as_ref() == Some(&identity) {
            return;
        }
        self.last = Some(identity);
        let opening = self.opening.take_if(|opening| {
            opening.thread == thread && opening.turn == turn && opening.item == item
        });
        let Some(text) = speech_text(text) else {
            return;
        };
        if let Some(spoken) = opening.and_then(|opening| opening.spoken)
            && let Some(rest) = text.strip_prefix(&spoken)
            && (rest.is_empty() || rest.starts_with(' '))
        {
            if !rest.is_empty() {
                self.enqueue(
                    thread,
                    turn,
                    SpeechPhase::Talk,
                    rest.trim_start().to_owned(),
                );
            }
        } else {
            self.enqueue(thread, turn, SpeechPhase::Talk, text);
        }
    }

    pub(crate) fn finish_turn(&mut self, thread: &str, turn: &str) {
        let key = TurnKey::new(thread, turn);
        if let Some(entry) = self.queued_turns.iter_mut().find(|entry| entry.key == key)
            && !entry.done
        {
            entry.done = true;
            let _ = self.queue.send(QueuedSpeech::TurnDone {
                thread: thread.to_owned(),
                turn: turn.to_owned(),
            });
        }
    }

    fn enqueue(&mut self, thread: &str, turn: &str, phase: SpeechPhase, text: String) {
        let text_bytes = text.len();
        let queued_bytes = self.pending_bytes.fetch_add(text_bytes, Ordering::Relaxed) + text_bytes;
        if self
            .queue
            .send(QueuedSpeech::Speech {
                thread: thread.to_owned(),
                turn: turn.to_owned(),
                phase,
                text,
            })
            .is_err()
        {
            self.pending_bytes.fetch_sub(text_bytes, Ordering::Relaxed);
            tracing::warn!(service = "ptts", "speech queue unavailable");
        } else {
            let key = TurnKey::new(thread, turn);
            if phase == SpeechPhase::Talk && !self.queued_turns.iter().any(|entry| entry.key == key)
            {
                if self.queued_turns.len() == REMEMBERED_TURNS {
                    self.queued_turns.pop_front();
                }
                self.queued_turns.push_back(QueuedTurn { key, done: false });
            }
            if queued_bytes > QUEUED_TEXT_WARNING_BYTES {
                tracing::warn!(
                    service = "ptts",
                    queued_bytes,
                    warning_bytes = QUEUED_TEXT_WARNING_BYTES,
                    "speech queue exceeds 1 KiB; keep response text small"
                );
            }
        }
    }
}

async fn next_speech(
    rx: &mut mpsc::UnboundedReceiver<QueuedSpeech>,
    pending_bytes: &AtomicUsize,
) -> Option<QueuedSpeech> {
    let speech = rx.recv().await?;
    pending_bytes.fetch_sub(speech.text().map_or(0, str::len), Ordering::Relaxed);
    Some(speech)
}

#[derive(Deserialize)]
struct Health {
    protocol: String,
    ready: bool,
    tts: bool,
    #[serde(default)]
    turn_cues: bool,
}

#[derive(Deserialize)]
struct SpeechResponse {
    audio_ms: u64,
}
impl Health {
    fn is_ready(&self) -> bool {
        self.protocol == SERVICE_PROTOCOL && self.ready && self.tts
    }
}
#[cfg(not(test))]
async fn ready(client: &reqwest::Client) -> Option<Health> {
    let Ok(response) = client
        .get(format!("{SERVICE_ENDPOINT}/health"))
        .timeout(Duration::from_millis(750))
        .send()
        .await
    else {
        return None;
    };
    if !response.status().is_success() {
        return None;
    }
    response
        .json::<Health>()
        .await
        .ok()
        .filter(Health::is_ready)
}
#[cfg(not(test))]
fn launch() -> Result<(), String> {
    trueos::vshell::launch_with_destination(
        "apps",
        LAUNCH_COMMAND,
        trueos::vshell::LaunchDestination::Headless,
    )
    .map_err(|code| format!("ptts Blueprint launch ({code})"))
}
#[cfg(not(test))]
async fn ensure_service(client: &reqwest::Client) -> Result<Health, String> {
    if let Some(health) = ready(client).await {
        return Ok(health);
    }
    launch()?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(health) = ready(client).await {
            return Ok(health);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("ptts readiness timed out".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
#[cfg(not(test))]
async fn worker(mut rx: mpsc::UnboundedReceiver<QueuedSpeech>, pending_bytes: Arc<AtomicUsize>) {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(250))
        .timeout(Duration::from_secs(185))
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            tracing::warn!(service = "ptts", "speech client: {e}");
            return;
        }
    };
    // Start speech alongside Lily and SQLite, independently of the first reply.
    if let Err(e) = ensure_service(&client).await {
        tracing::warn!(service = "ptts", "speech startup: {e}");
    }
    let mut cues = CueLedger::default();
    while let Some(speech) = next_speech(&mut rx, &pending_bytes).await {
        let (thread, turn, phase, text) = match speech {
            QueuedSpeech::Speech {
                thread,
                turn,
                phase,
                text,
            } => (thread, turn, phase, text),
            QueuedSpeech::TurnDone { thread, turn } => {
                if cues.take_done(&TurnKey::new(&thread, &turn)) {
                    match client
                        .post(format!("{SERVICE_ENDPOINT}/cue"))
                        .json(&serde_json::json!({"cue":"done"}))
                        .send()
                        .await
                    {
                        Ok(response) if response.status().is_success() => {}
                        Ok(response) => tracing::warn!(
                            service = "ptts",
                            "completion cue rejected: {}",
                            response.status()
                        ),
                        Err(e) => tracing::warn!(service = "ptts", "completion cue request: {e}"),
                    }
                }
                continue;
            }
        };
        let key = TurnKey::new(&thread, &turn);
        let health = match ensure_service(&client).await {
            Ok(health) => health,
            Err(e) => {
                if phase == SpeechPhase::Talk {
                    cues.talk_failed(key);
                }
                tracing::warn!(service = "ptts", "speech unavailable: {e}");
                continue;
            }
        };
        let body = cues.speech_body(key.clone(), phase, &text, health.turn_cues);
        // Submit FIFO entries once; never retry a possibly accepted POST.
        match client
            .post(format!("{SERVICE_ENDPOINT}/speech"))
            .json(&body)
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {
                match response.json::<SpeechResponse>().await {
                    Ok(result) => {
                        cues.speech_response(key, phase, health.turn_cues, result.audio_ms)
                    }
                    Err(e) => {
                        cues.request_failed(key, phase);
                        tracing::warn!(service = "ptts", "speech response: {e}");
                    }
                }
            }
            Ok(response) => {
                cues.request_failed(key, phase);
                tracing::warn!(service = "ptts", "speech rejected: {}", response.status())
            }
            Err(e) => {
                cues.request_failed(key, phase);
                tracing::warn!(service = "ptts", "speech request: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intros_are_once_per_phase_and_keyed_by_thread_and_turn() {
        let mut cues = CueLedger::default();
        let key = TurnKey::new("thread", "turn");
        assert_eq!(
            cues.speech_body(key.clone(), SpeechPhase::Thought, "First.", true)["intro"],
            "startthink"
        );
        assert!(
            cues.speech_body(key.clone(), SpeechPhase::Thought, "Second thought.", true)
                .get("intro")
                .is_none()
        );
        assert_eq!(
            cues.speech_body(key.clone(), SpeechPhase::Talk, "Opening.", true)["intro"],
            "starttalk"
        );
        assert!(
            cues.speech_body(key, SpeechPhase::Talk, "Remainder.", true)
                .get("intro")
                .is_none()
        );
        for key in [
            TurnKey::new("other-thread", "turn"),
            TurnKey::new("thread", "next-turn"),
        ] {
            assert_eq!(
                cues.speech_body(key, SpeechPhase::Talk, "New answer.", true)["intro"],
                "starttalk"
            );
        }
        for index in 0..REMEMBERED_TURNS * 2 {
            cues.speech_body(
                TurnKey::new("thread", &index.to_string()),
                SpeechPhase::Talk,
                "Answer.",
                true,
            );
        }
        assert_eq!(cues.turns.len(), REMEMBERED_TURNS);
    }

    #[test]
    fn older_services_keep_plain_speech_and_done_requires_successful_audio() {
        let health: Health = serde_json::from_value(
            serde_json::json!({"protocol":"ptts-v1","ready":true,"tts":true}),
        )
        .unwrap();
        assert!(health.is_ready());
        assert!(!health.turn_cues);
        let mut cues = CueLedger::default();
        let old = TurnKey::new("thread", "old-service");
        assert_eq!(
            cues.speech_body(old.clone(), SpeechPhase::Talk, "Hello.", health.turn_cues),
            serde_json::json!({"text":"Hello."})
        );
        cues.speech_response(old.clone(), SpeechPhase::Talk, health.turn_cues, 100);
        assert!(!cues.take_done(&old));

        let zero = TurnKey::new("thread", "emoji-only");
        let response: SpeechResponse =
            serde_json::from_value(serde_json::json!({"audio_ms":0})).unwrap();
        cues.speech_response(zero.clone(), SpeechPhase::Talk, true, response.audio_ms);
        assert!(!cues.take_done(&zero));
        assert!(!cues.take_done(&TurnKey::new("thread", "no-reply")));

        let success = TurnKey::new("thread", "success");
        cues.speech_response(success.clone(), SpeechPhase::Talk, true, 100);
        cues.speech_response(success.clone(), SpeechPhase::Talk, true, 0);
        assert!(cues.take_done(&success));
        assert!(!cues.take_done(&success));

        let failed = TurnKey::new("thread", "failed-remainder");
        cues.speech_response(failed.clone(), SpeechPhase::Talk, true, 100);
        cues.talk_failed(failed.clone());
        assert!(!cues.take_done(&failed));
    }

    #[test]
    fn known_zero_audio_rearms_unused_intros_but_audible_or_ambiguous_requests_do_not() {
        for (phase, intro) in [
            (SpeechPhase::Thought, "startthink"),
            (SpeechPhase::Talk, "starttalk"),
        ] {
            let mut cues = CueLedger::default();
            let key = TurnKey::new("thread", "silent-then-speech");
            assert_eq!(
                cues.speech_body(key.clone(), phase, "🙂", true)["intro"],
                intro
            );
            cues.speech_response(key.clone(), phase, true, 0);
            assert_eq!(
                cues.speech_body(key.clone(), phase, "Real speech.", true)["intro"],
                intro
            );
            cues.speech_response(key.clone(), phase, true, 100);
            assert!(
                cues.speech_body(key.clone(), phase, "🙂", true)
                    .get("intro")
                    .is_none()
            );
            cues.speech_response(key.clone(), phase, true, 0);
            assert!(
                cues.speech_body(key, phase, "More speech.", true)
                    .get("intro")
                    .is_none()
            );

            let uncertain = TurnKey::new("thread", "uncertain");
            cues.speech_body(uncertain.clone(), phase, "Possibly accepted.", true);
            cues.request_failed(uncertain.clone(), phase);
            assert!(
                cues.speech_body(uncertain.clone(), phase, "🙂", true)
                    .get("intro")
                    .is_none()
            );
            cues.speech_response(uncertain.clone(), phase, true, 0);
            assert!(
                cues.speech_body(uncertain, phase, "Later speech.", true)
                    .get("intro")
                    .is_none()
            );
        }
        // Missing telemetry is ambiguous, not explicit proof of zero audio.
        assert!(serde_json::from_value::<SpeechResponse>(serde_json::json!({"ok":true})).is_err());
    }

    #[tokio::test]
    async fn completion_marker_follows_opening_and_remainder_once_without_counting_bytes() {
        let (mut reader, mut rx) = ReadAloud::channel();
        reader.start_answer("thread", "turn", "item", "Opening sentence. Remainder");
        reader.speak(
            "thread",
            "turn",
            "item",
            "Opening sentence. Remainder finished.",
        );
        reader.finish_turn("thread", "turn");
        reader.finish_turn("thread", "turn");
        let pending = Arc::clone(&reader.pending_bytes);
        assert_eq!(
            pending.load(Ordering::Relaxed),
            "Opening sentence.Remainder finished.".len()
        );
        drop(reader);
        for text in ["Opening sentence.", "Remainder finished."] {
            assert_eq!(
                next_speech(&mut rx, &pending).await.unwrap(),
                QueuedSpeech::Speech {
                    thread: "thread".into(),
                    turn: "turn".into(),
                    phase: SpeechPhase::Talk,
                    text: text.into(),
                }
            );
        }
        assert_eq!(pending.load(Ordering::Relaxed), 0);
        assert_eq!(
            next_speech(&mut rx, &pending).await.unwrap(),
            QueuedSpeech::TurnDone {
                thread: "thread".into(),
                turn: "turn".into()
            }
        );
        assert_eq!(pending.load(Ordering::Relaxed), 0);
        assert!(next_speech(&mut rx, &pending).await.is_none());
    }

    #[test]
    fn no_reply_code_only_and_thought_only_turns_have_no_completion_marker() {
        let (mut reader, mut rx) = ReadAloud::channel();
        reader.finish_turn("thread", "no-reply");
        reader.speak("thread", "code-only", "item", "```rust\nsecret();\n```");
        reader.finish_turn("thread", "code-only");
        assert!(rx.try_recv().is_err());
        reader.finish_summary("thread", "thought-only", "item", &["One thought.".into()]);
        reader.finish_turn("thread", "thought-only");
        assert_eq!(
            rx.try_recv().unwrap(),
            QueuedSpeech::Speech {
                thread: "thread".into(),
                turn: "thought-only".into(),
                phase: SpeechPhase::Thought,
                text: "One thought.".into()
            }
        );
        assert!(rx.try_recv().is_err());
        // An identical item ID on another turn/thread must not suppress its thought.
        reader.finish_summary(
            "other",
            "thought-only",
            "item",
            &["Another thought.".into()],
        );
        assert_eq!(rx.try_recv().unwrap().text(), Some("Another thought."));
    }

    #[test]
    fn queues_only_the_first_complete_sentence_per_summary_item() {
        let (mut reader, mut rx) = ReadAloud::channel();

        reader.speak_summary("thread", "turn", "first", "The version is 1.", false);
        assert!(rx.try_recv().is_err());
        reader.speak_summary("thread", "turn", "first", "2. I will", false);
        assert_eq!(
            rx.try_recv().unwrap().text().unwrap(),
            "The version is 1.2."
        );
        reader.speak_summary("thread", "turn", "first", " check the logs.", true);
        assert!(rx.try_recv().is_err());

        reader.speak_summary("thread", "turn", "second", "The logs are clear.", false);
        assert!(rx.try_recv().is_err());
        reader.speak_summary("thread", "turn", "second", "", true);
        reader.speak("thread", "turn", "reply", "Done.");
        assert_eq!(
            rx.try_recv().unwrap().text().unwrap(),
            "The logs are clear."
        );
        assert_eq!(rx.try_recv().unwrap().text().unwrap(), "Done.");

        reader.speak_summary("thread", "turn", "third", "An unfinished fragment", true);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn service_endpoint_protocol_and_launch_identity_stay_together() {
        assert_eq!(SERVICE_ENDPOINT, "http://127.0.0.1:9773");
        assert_eq!(SERVICE_PROTOCOL, "ptts-v1");
        assert_eq!(LAUNCH_COMMAND, "launch --headless ptts\n");
    }
    #[test]
    fn readiness_requires_pocket_protocol_and_a_ready_tts_model() {
        for protocol in ["ptts-v1", "other"] {
            for ready in [false, true] {
                for tts in [false, true] {
                    let health = Health {
                        protocol: protocol.into(),
                        ready,
                        tts,
                        turn_cues: false,
                    };
                    assert_eq!(
                        health.is_ready(),
                        protocol == SERVICE_PROTOCOL && ready && tts
                    );
                }
            }
        }
    }
    #[test]
    fn speaks_prose_and_labels_without_code_or_url_destinations() {
        assert_eq!(
            speech_text(
                "**Hello** [friend](https://example.com).\n\n```rust\nsecret();\n```\nUse `cargo test`. ![image](file:///tmp/pic.png)"
            ),
            Some("Hello friend. Use cargo test.".into())
        );
    }
    #[test]
    fn refuses_empty_or_oversized_answers_without_truncating_meaning() {
        assert!(speech_text("```\ncode\n```").is_none());
        assert!(speech_text(&"é".repeat(MAX_TEXT_BYTES)).is_none());
    }
    #[tokio::test]
    async fn keeps_completion_order_and_counts_pending_utf8_bytes() {
        let (mut reader, mut rx) = ReadAloud::channel();
        let pending_bytes = Arc::clone(&reader.pending_bytes);
        reader.speak("thread", "turn", "item", "Hello");
        reader.speak("thread", "turn", "item", "Hello again");
        reader.speak("thread", "next", "item", "Grüße");
        assert_eq!(pending_bytes.load(Ordering::Relaxed), "HelloGrüße".len());
        drop(reader);
        assert_eq!(
            next_speech(&mut rx, &pending_bytes)
                .await
                .as_ref()
                .and_then(QueuedSpeech::text),
            Some("Hello")
        );
        assert_eq!(pending_bytes.load(Ordering::Relaxed), "Grüße".len());
        assert_eq!(
            next_speech(&mut rx, &pending_bytes)
                .await
                .as_ref()
                .and_then(QueuedSpeech::text),
            Some("Grüße")
        );
        assert_eq!(pending_bytes.load(Ordering::Relaxed), 0);
        assert!(next_speech(&mut rx, &pending_bytes).await.is_none());
    }
    #[tokio::test]
    async fn warning_threshold_preserves_all_queued_text() {
        let (mut reader, mut rx) = ReadAloud::channel();
        let first = "a".repeat(QUEUED_TEXT_WARNING_BYTES);
        reader.speak("thread", "first", "item", &first);
        reader.speak("thread", "next", "item", "é");
        assert_eq!(reader.pending_bytes.load(Ordering::Relaxed), 1026);
        assert_eq!(
            next_speech(&mut rx, &reader.pending_bytes)
                .await
                .as_ref()
                .and_then(QueuedSpeech::text),
            Some(first.as_str())
        );
        assert_eq!(
            next_speech(&mut rx, &reader.pending_bytes)
                .await
                .as_ref()
                .and_then(QueuedSpeech::text),
            Some("é")
        );
        assert_eq!(reader.pending_bytes.load(Ordering::Relaxed), 0);
    }
}
