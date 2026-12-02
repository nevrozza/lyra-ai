//! Incremental history read checkpoints. The saved JSONL remains authoritative.
use std::{
    hash::{DefaultHasher, Hasher},
    collections::{HashMap, VecDeque},
    fs,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    sync::{Arc, Weak},
};

// Use identical line boundaries for both fresh parsing and prefix validation.
// The digest is an in-memory cache fingerprint, not a security guarantee.
// Even atomic replacements can reuse the parser if their prefix is unchanged.
fn verified_prefix(
    reader: &mut impl BufRead, length: u64, digest: u64,
) -> io::Result<Option<DefaultHasher>> {
    let mut prefix = reader.take(length);
    let mut hasher = DefaultHasher::new();
    let mut line = Vec::new();
    while prefix.read_until(b'\n', &mut line)? != 0 {
        if !line.ends_with(b"\n") { return Ok(None); }
        hasher.write(&line);
        line.clear();
    }
    Ok((prefix.limit() == 0 && hasher.finish() == digest).then_some(hasher))
}

use serde_json::Value;
use crate::{benchmark, context, run::CHAT_THINKING_LIMIT};
use lyra_workspace::storage::FileStamp;
use super::{Catalog, Message, MessageOriginEntry, Result, SessionKey, SkillReads, Store,
    USER_STOP_TEXT, append_tool_calls, entry_timestamp, finish_tool, message_usage, missing,
    push_user_stop, storage};

pub(super) struct HistorySnapshot {
    project_id: u64,
    session_id: u64,
    catalog: Weak<Catalog>,
    stamp: FileStamp,
    offset: u64,
    prefix_digest: u64,
    state: HistoryState,
}

// Store the parser state before adding synthetic trailing messages. A later
// tool result may update an earlier tool card, and new timestamps may move
// stop notices into the middle of the visible history.
#[derive(Clone, Default)]
struct HistoryState {
    messages: VecDeque<Message>,
    pending_origin: Option<MessageOriginEntry>,
    skill_reads: SkillReads,
    turn_model: Option<String>,
    model_aliases: Option<HashMap<String, String>>,
    saw_queued_prompt: bool,
    consumed_stops: usize,
}

impl HistoryState {
    fn render(&self, queued: Option<Message>, status: Option<Message>, stops: &[u64]) -> VecDeque<Message> {
        let mut messages = self.messages.clone();
        if !self.saw_queued_prompt && messages.len() < 100
            && let Some(message) = queued
        {
            messages.push_front(message);
        }
        for &timestamp in &stops[self.consumed_stops..] {
            push_user_stop(&mut messages, timestamp);
        }
        if let Some(message) = status {
            if messages.len() == 100 { messages.pop_front(); }
            messages.push_back(message);
        }
        messages
    }
}

fn history_aliases(benchmarks: &benchmark::Store) -> io::Result<HashMap<String, String>> {
    Ok(benchmarks.known_models()?.into_iter().map(|name| (context::alias(&name), name)).collect())
}

impl Store {
    pub(in crate::server) fn history(
        &self,
        key: SessionKey,
        benchmarks: &benchmark::Store,
        dashboard: bool,
    ) -> Result<VecDeque<Message>> {
        let catalog = self.snapshot()?;
        let project = catalog
            .projects
            .iter()
            .find(|project| project.id == key.project_id)
            .ok_or_else(|| missing("Project"))?;
        let session = project.session(key.project_session_id)?;
        let queued_message = session
            .job
            .as_ref()
            .and_then(|job| job.initial_message(session.id));
        let all_stops = catalog.user_stops.get(&key.project_session_id)
            .map(Vec::as_slice).unwrap_or_default();
        let status_message = session.job.as_ref().and_then(|job| {
            job.status_message()
        });
        // Running cancellations have an independently persisted timestamped notice.
        let status_message = status_message.filter(|message| {
            all_stops.is_empty() || message.text != USER_STOP_TEXT
        });
        let path = self.session_file(key.project_session_id);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut messages = VecDeque::new();
                messages.extend(queued_message);
                for &timestamp in all_stops { push_user_stop(&mut messages, timestamp); }
                messages.extend(status_message);
                return Ok(messages);
            }
            Err(error) => return Err(storage(error)),
        };
        let metadata = file.metadata().ok();
        let stamp = metadata.as_ref().and_then(FileStamp::from_metadata);
        let slot = usize::from(dashboard);
        let cached = self.history_cache.lock().ok().and_then(|cache| cache[slot].clone())
            .filter(|cached| cached.project_id == key.project_id
                && cached.session_id == key.project_session_id
                && cached.catalog.ptr_eq(&Arc::downgrade(&catalog))
                && cached.state.model_aliases.as_ref().is_none_or(|aliases|
                    history_aliases(benchmarks).is_ok_and(|current| &current == aliases)));
        if let Some(cached) = &cached
            && Some(cached.stamp) == stamp
            && FileStamp::read(&path) == stamp
        {
            return Ok(cached.state.render(queued_message, status_message, all_stops));
        }

        let mut reader = BufReader::new(file);
        let mut hasher = DefaultHasher::new();
        let mut offset = 0;
        let mut state = HistoryState::default();
        if let Some(cached) = cached
            && metadata.as_ref().is_some_and(|metadata| metadata.len() > cached.offset)
        {
            match verified_prefix(&mut reader, cached.offset, cached.prefix_digest).map_err(storage)? {
                Some(prefix) => {
                    hasher = prefix;
                    offset = cached.offset;
                    state = cached.state.clone();
                }
                None => { reader.seek(SeekFrom::Start(0)).map_err(storage)?; }
            }
        }
        let HistoryState {
            mut messages, mut pending_origin, mut skill_reads, mut turn_model,
            mut model_aliases, mut saw_queued_prompt, consumed_stops,
        } = state;
        let mut stops = all_stops.iter().copied().skip(consumed_stops).peekable();
        let mut cacheable = true;
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line).map_err(storage)?;
            if read == 0 { break; }
            offset += read as u64;
            // Do not resume from an unterminated line, even if it is valid JSON.
            cacheable &= line.ends_with(b"\n");
            hasher.write(&line);
            // Preserve the original BufRead::lines invalid UTF-8 behavior.
            let line = std::str::from_utf8(&line).map_err(|error|
                storage(io::Error::new(io::ErrorKind::InvalidData, error)))?;
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                cacheable = false;
                continue;
            };
            if let Some(timestamp) = entry_timestamp(&entry) {
                while stops.peek().is_some_and(|stopped| *stopped < timestamp) {
                    push_user_stop(&mut messages, stops.next().expect("peeked stop"));
                }
            }
            if entry["type"] == "custom" && entry["customType"] == "lyra-message-origin" {
                pending_origin =
                    serde_json::from_value::<MessageOriginEntry>(entry["data"].clone()).ok();
                continue;
            }
            if dashboard && entry["type"] == "compaction" {
                if messages.len() == 100 {
                    messages.pop_front();
                }
                messages.push_back(Message {
                    tool: None,
                    usage: None,
                    role: "notice",
                    timestamp: entry_timestamp(&entry),
                    text: "История сжата для модели. Исходная переписка сохранена.".into(),
                    thinking: None,
                    model: None,
                    origin: None,
                    request_id: None,
                });
                continue;
            }
            if entry["type"] != "message" {
                continue;
            }
            let message = &entry["message"];
            if dashboard && let Some(skill) = skill_reads.observe(message) {
                // Keep failed explicit loads visible as tool cards; successful loads become notices.
                if message["toolName"] == "load_skill" {
                    messages.retain(|entry| !entry.tool.as_ref().is_some_and(|tool|
                        tool.name == "load_skill" && message["toolCallId"].as_str() == Some(tool.id.as_str())));
                }
                if messages.len() == 100 {
                    messages.pop_front();
                }
                messages.push_back(Message {
                    tool: None,
                    usage: None,
                    role: "notice",
                    timestamp: entry_timestamp(&entry),
                    text: format!("Использован скилл: {skill}"),
                    thinking: None,
                    model: None,
                    origin: None,
                    request_id: None,
                });
            }
            if message["role"] == "toolResult" {
                finish_tool(&mut messages, message, entry_timestamp(&entry), dashboard);
            }
            let role = match message["role"].as_str() {
                Some("user") => "user",
                Some("assistant") => "assistant",
                _ => continue,
            };
            let metadata = if role == "user" {
                pending_origin.take().filter(|origin| {
                    Some(origin.message_timestamp) == message["timestamp"].as_u64()
                })
            } else {
                None
            };
            if role == "user" {
                if let Some(queued) = &queued_message {
                    saw_queued_prompt |= metadata
                        .as_ref()
                        .is_some_and(|meta| meta.request_id == queued.request_id);
                }
                turn_model = metadata
                    .as_ref()
                    .and_then(|metadata| metadata.model.clone());
            }
            let content = &message["content"];
            let text = content.as_str().map(str::to_owned).unwrap_or_else(|| {
                content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            let thinking = (dashboard && role == "assistant")
                .then(|| {
                    content
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|part| part["type"] == "thinking")
                        .filter_map(|part| part["thinking"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|thinking| !thinking.trim().is_empty());
            let displayed_message = !text.is_empty() || thinking.is_some();
            let usage = if dashboard && role == "assistant" { message_usage(message) } else { None };
            if displayed_message {
                if messages.len() == 100 {
                    messages.pop_front();
                }
                let model = if role == "assistant" {
                    turn_model.clone().or_else(|| {
                        let model = message["model"].as_str()?;
                        if !context::is_alias(model) {
                            return Some(model.to_owned());
                        }
                        model_aliases
                            .get_or_insert_with(|| {
                                history_aliases(benchmarks).unwrap_or_else(|_| {
                                    cacheable = false;
                                    HashMap::new()
                                })
                            })
                            .get(context::profile_base(model)?)
                            .cloned()
                    })
                } else {
                    None
                };
                messages.push_back(Message {
                    tool: None,
                    usage,
                    role,
                    timestamp: entry_timestamp(&entry),
                    text: text[..text.floor_char_boundary(24_000)].to_owned(),
                    thinking: thinking.map(|mut text| {
                        text.truncate(text.floor_char_boundary(CHAT_THINKING_LIMIT));
                        text
                    }),
                    model,
                    origin: metadata.as_ref().map(|metadata| metadata.origin),
                    request_id: metadata.and_then(|metadata| metadata.request_id),
                });
            }
            if role == "assistant" {
                let appended = append_tool_calls(&mut messages, content, entry_timestamp(&entry), dashboard);
                if !displayed_message && usage.is_some() && appended > 0 {
                    // A tool-only generation belongs to the first retained call, not every call.
                    let first = messages.len().saturating_sub(appended);
                    if let Some(message) = messages.get_mut(first) { message.usage = usage; }
                }
            }
        }
        let state = HistoryState {
            messages, pending_origin, skill_reads, turn_model, model_aliases,
            saw_queued_prompt, consumed_stops: all_stops.len() - stops.count(),
        };
        let rendered = state.render(queued_message, status_message, all_stops);
        if cacheable
            && let Some(stamp) = stamp
            && metadata.as_ref().is_some_and(|metadata| metadata.len() == offset)
            && FileStamp::read(&path) == Some(stamp)
            && let Ok(mut cache) = self.history_cache.lock()
        {
            cache[slot] = Some(Arc::new(HistorySnapshot {
                project_id: key.project_id,
                session_id: key.project_session_id,
                catalog: Arc::downgrade(&catalog),
                stamp, offset, prefix_digest: hasher.finish(), state,
            }));
        }
        Ok(rendered)
    }
}
