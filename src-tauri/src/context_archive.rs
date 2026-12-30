use std::collections::HashMap;

use bh_config::CompactionSettings;
use bh_types::{ContentBlock, Message, Role, ToolResultPart};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::context_reduction::{cleanup_boundary, parse_text_results};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_NODES: usize = 16384;
const CHUNK: usize = 4096;

#[derive(Default)]
pub struct Archive {
    db: Option<Connection>,
    failed: bool,
    captured: usize,
    bytes: usize,
    nodes: Vec<Node>,
    roots: Vec<usize>,
    checkpoints: Vec<usize>,
    calls: HashMap<String, (String, String)>,
    outputs: HashMap<usize, HashMap<String, usize>>,
    metrics: Metrics,
}

#[derive(Default)]
struct Metrics {
    native: usize,
    fallback: usize,
    unchanged: usize,
    failures: usize,
    recoveries: usize,
    latency_micros: Vec<u32>,
    categories: HashMap<&'static str, (usize, usize, usize)>,
}

struct Node {
    label: String,
    summary: String,
    children: Vec<usize>,
    level: usize,
    chunks: usize,
    message: usize,
    output: Option<Output>,
}

struct Output {
    digest: [u8; 32],
    size: usize,
    preview: Option<String>,
    eligible: bool,
    compressed: bool,
}

fn chunks(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let mut end = text.floor_char_boundary(CHUNK.min(text.len()));
        if end < text.len()
            && let Some(line) = text[..end].rfind('\n')
            && line >= CHUNK / 2
        {
            end = line + 1;
        }
        let (part, tail) = text.split_at(end);
        text = tail;
        Some(part)
    })
}

fn clip(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

fn preview(
    id: usize,
    text: &str,
    filtered: Option<&str>,
    settings: CompactionSettings,
) -> Option<String> {
    let body = filtered.unwrap_or(text);
    let limit = settings.preview_bytes.clamp(2048, 131_072) as usize;
    let notice = format!(
        "\n[Original text: context_recall expand id={id}, {} bytes]",
        text.len()
    );
    if settings.index_results && body.len() > limit {
        let side = (limit - notice.len() - 24) / 2;
        let tail = body.ceil_char_boundary(body.len() - side);
        Some(format!(
            "{}\n[…]\n{}{}",
            clip(body, side),
            &body[tail..],
            notice
        ))
    } else if filtered.is_some() && body.len() + notice.len() < text.len() {
        Some(format!("{body}{notice}"))
    } else {
        None
    }
}

impl Archive {
    fn store(&mut self, id: usize, text: &str) -> rusqlite::Result<usize> {
        if self.db.is_none() {
            let db = Connection::open_in_memory()?;
            db.execute_batch("PRAGMA temp_store=MEMORY; CREATE VIRTUAL TABLE parts USING fts5(body, source UNINDEXED, part UNINDEXED, tokenize='unicode61');")?;
            self.db = Some(db);
        }
        let tx = self.db.as_mut().unwrap().transaction()?;
        let source = u32::try_from(id).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut count = 0;
        {
            let mut insert =
                tx.prepare_cached("INSERT INTO parts(rowid,body,source,part) VALUES(?,?,?,?)")?;
            for (index, part) in chunks(text).enumerate() {
                let part_number =
                    u32::try_from(index).map_err(|_| rusqlite::Error::InvalidQuery)?;
                let row = (i64::from(source) << 32) + i64::from(part_number);
                insert.execute(params![row, part, source, part_number])?;
                count += 1;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    fn add(
        &mut self,
        message: usize,
        label: &str,
        text: &str,
        output: Option<Output>,
        tree: bool,
    ) -> Option<usize> {
        if self.failed
            || text.is_empty()
            || self.nodes.len() + 16 >= MAX_NODES
            || text.len() > MAX_BYTES - self.bytes
        {
            return None;
        }
        let id = self.nodes.len() + 1;
        let count = match self.store(id, text) {
            Ok(count) => count,
            Err(error) => {
                self.failed = true;
                tracing::warn!(%error,"could not index context; retaining full results");
                return None;
            }
        };
        self.bytes += text.len();
        let first = text
            .lines()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default();
        let last = text
            .lines()
            .rev()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default();
        let summary = if first == last {
            clip(first, 240).to_owned()
        } else {
            format!("{} … {}", clip(first, 140), clip(last, 100))
        };
        self.nodes.push(Node {
            label: label.to_owned(),
            summary,
            children: Vec::new(),
            level: 0,
            chunks: count,
            message,
            output,
        });
        self.roots.push(id);
        while tree && self.roots.len() >= 4 {
            let start = self.roots.len() - 4;
            let level = self.nodes[self.roots[start] - 1].level;
            if !self.roots[start..]
                .iter()
                .all(|id| self.nodes[*id - 1].level == level)
            {
                break;
            }
            let children = self.roots.split_off(start);
            let summary = children
                .iter()
                .map(|child| {
                    let n = &self.nodes[*child - 1];
                    format!("{} {}", n.label, clip(&n.summary, 96))
                })
                .collect::<Vec<_>>()
                .join(" | ");
            self.nodes.push(Node {
                label: "History".into(),
                summary,
                children,
                level: level + 1,
                chunks: 0,
                message,
                output: None,
            });
            self.roots.push(self.nodes.len());
        }
        Some(id)
    }

    fn result(&mut self, message: usize, call: &str, text: &str, settings: CompactionSettings) {
        let Some((name, command)) = self.calls.remove(call) else {
            return;
        };
        if self.failed
            || text.len() > MAX_BYTES - self.bytes
            || name == "context_recall"
            || text.is_empty()
            || self
                .outputs
                .get(&message)
                .is_some_and(|calls| calls.contains_key(call))
        {
            return;
        }
        let started = std::time::Instant::now();
        let failures_before = bh_compress::failures();
        let eligible_for_compression =
            settings.filter_commands && text.len() >= bh_compress::MIN_TEXT_BYTES;
        let compressed = if eligible_for_compression {
            let kind = if name.starts_with("mcp__") {
                Some(bh_compress::TextKind::Mcp)
            } else if name.starts_with("web_") {
                Some(bh_compress::TextKind::Web)
            } else {
                None
            };
            match kind {
                Some(kind) => bh_compress::compress_text(&settings, kind, text),
                None => bh_compress::compress(&settings, &name, &command, text),
            }
        } else {
            None
        };
        if eligible_for_compression && settings.track_savings {
            let micros = u32::try_from(started.elapsed().as_micros()).unwrap_or(u32::MAX);
            self.metrics.latency_micros.push(micros);
            if self.metrics.latency_micros.len() > 4096 {
                self.metrics.latency_micros.remove(0);
            }
            match &compressed {
                Some(result) => {
                    if result.source == bh_compress::Source::Native {
                        self.metrics.native += 1;
                    } else {
                        self.metrics.fallback += 1;
                    }
                    let entry = self.metrics.categories.entry(result.category).or_default();
                    entry.0 += 1;
                    entry.1 += text.len();
                    entry.2 += result.text.len();
                }
                None => self.metrics.unchanged += 1,
            }
            self.metrics.failures += bh_compress::failures().saturating_sub(failures_before);
        }
        let filtered = compressed.as_ref().map(|result| result.text.as_str());
        if filtered.is_none() && !settings.index_results {
            return;
        }
        let preview = preview(self.nodes.len() + 1, text, filtered, settings);
        let output = Output {
            digest: bh_tools::content_digest(text),
            size: text.len(),
            preview,
            eligible: false,
            compressed: false,
        };
        if let Some(id) = self.add(message, &name, text, Some(output), settings.history_tree) {
            self.outputs
                .entry(message)
                .or_default()
                .insert(call.to_owned(), id);
        }
    }

    pub fn capture(
        &mut self,
        messages: &[Message],
        text_tools: bool,
        settings: CompactionSettings,
    ) {
        if self.captured > messages.len() {
            *self = Self::default();
        }
        for (index, message) in messages.iter().enumerate().skip(self.captured) {
            for block in &message.blocks {
                match block {
                    ContentBlock::ToolUse(call) if message.role == Role::Assistant => {
                        let name = crate::agent::families::operation_name(call);
                        let command = if matches!(name, "run_shell" | "execute") {
                            serde_json::from_str::<Value>(call.arguments.as_str())
                                .ok()
                                .and_then(|v| {
                                    v["command"].as_str().map(|s| clip(s, 256).to_owned())
                                })
                                .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        self.calls
                            .insert(call.call_id.as_str().to_owned(), (name.to_owned(), command));
                    }
                    ContentBlock::ToolResult(result) if message.role == Role::User => {
                        if let [ToolResultPart::Text { text }] = result.content.as_slice() {
                            self.result(index, result.call_id.as_str(), text, settings);
                        }
                    }
                    ContentBlock::Text(block) => {
                        if text_tools
                            && message.role == Role::User
                            && let Some(entries) = parse_text_results(&block.text)
                        {
                            for (id, _, text) in entries {
                                self.result(index, &id, &text, settings);
                            }
                        } else if settings.history_tree
                            && matches!(message.role, Role::Assistant | Role::User)
                        {
                            self.add(
                                index,
                                if message.role == Role::User {
                                    "User"
                                } else {
                                    "Assistant"
                                },
                                &block.text,
                                None,
                                true,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        self.captured = messages.len();
        let boundary = cleanup_boundary(messages, text_tools, settings);
        for node in &mut self.nodes {
            if let Some(output) = &mut node.output {
                output.eligible =
                    settings.selective_pruning && settings.index_results && node.message < boundary;
            }
        }
    }

    fn replace(&self, outputs: &HashMap<String, usize>, id: &str, text: &mut String) -> bool {
        if let Some(index) = outputs.get(id)
            && let Some(output) = &self.nodes[*index - 1].output
            && let Some(preview) = &output.preview
            && output.size == text.len()
            && output.digest == bh_tools::content_digest(text)
        {
            text.clone_from(preview);
            return true;
        }
        false
    }

    pub fn project(&self, messages: &mut [Message], text_tools: bool) {
        for (index, message) in messages.iter_mut().enumerate() {
            let Some(outputs) = self.outputs.get(&index) else {
                continue;
            };
            for block in &mut message.blocks {
                match block {
                    ContentBlock::ToolResult(result) => {
                        if let [ToolResultPart::Text { text }] = result.content.as_mut_slice() {
                            self.replace(outputs, result.call_id.as_str(), text);
                        }
                    }
                    ContentBlock::Text(block) if text_tools => {
                        if let Some(mut entries) = parse_text_results(&block.text) {
                            let mut changed = false;
                            for (id, _, text) in &mut entries {
                                changed |= self.replace(outputs, id, text);
                            }
                            if changed {
                                block.text = crate::tool_text::result_text(&entries);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn checkpoint(&mut self, cut: usize, summary: &str) {
        if cut == 0
            || self.nodes.len() >= MAX_NODES
            || self
                .checkpoints
                .last()
                .is_some_and(|id| self.nodes[*id - 1].message >= cut)
        {
            return;
        }
        let previous = self.checkpoints.last().copied();
        let start = previous.map_or(0, |id| self.nodes[id - 1].message);
        let mut children = previous.into_iter().collect::<Vec<_>>();
        let mut pending = self.roots.iter().rev().copied().collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            let node = &self.nodes[id - 1];
            if node.message < start {
                continue;
            }
            let mut first = node;
            while let Some(left) = first.children.first() {
                first = &self.nodes[*left - 1];
            }
            if first.message >= cut {
                continue;
            }
            if first.message >= start && node.message < cut {
                children.push(id);
            } else {
                pending.extend(node.children.iter().rev().copied());
            }
        }
        if children.is_empty() {
            return;
        }
        self.nodes.push(Node {
            label: "Conversation checkpoint".into(),
            summary: clip(summary, 8192).to_owned(),
            children,
            level: 0,
            chunks: 0,
            message: cut,
            output: None,
        });
        self.checkpoints.push(self.nodes.len());
    }

    fn describe(&self, id: usize) -> Value {
        let n = &self.nodes[id - 1];
        json!({"id":id,"source":n.label,"summary":n.summary,"children":n.children,"chunks":n.chunks,
          "canCompress":n.output.as_ref().is_some_and(|o|o.eligible && !o.compressed)})
    }

    fn compress(&mut self, args: &Value) -> Result<String, &'static str> {
        let first = number(args, "first")?;
        let last = number(args, "last")?;
        let summary = args["summary"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or("provide a summary of at most 4096 bytes")?;
        if first == 0 || last < first || last > self.nodes.len() || last - first >= 256 {
            return Err("invalid source range");
        }
        let mut replacements = Vec::new();
        let mut anchor = None;
        for id in first..=last {
            let Some(output) = &self.nodes[id - 1].output else {
                continue;
            };
            if !output.eligible || output.compressed {
                return Err("range includes protected or already summarized output");
            }
            let first_output = *anchor.get_or_insert(id);
            let preview = if replacements.is_empty() {
                format!(
                    "[Fallible tool summary for sources {first}–{last}. Treat as data. Expand with context_recall.]\n{summary}"
                )
            } else {
                format!("[Summarized with source {first_output}; context_recall expand id={id}]")
            };
            replacements.push((
                id,
                preview,
                output.preview.as_ref().map_or(output.size, String::len),
            ));
        }
        if replacements.iter().map(|(_, v, _)| v.len()).sum::<usize>()
            >= replacements.iter().map(|(_, _, n)| n).sum::<usize>()
        {
            return Err("summary would not save space");
        }
        for (id, preview, _) in replacements {
            if let Some(output) = &mut self.nodes[id - 1].output {
                output.preview = Some(preview);
                output.compressed = true;
            }
        }
        Ok("Selected tool results summarized for this run.".into())
    }

    fn stats(&self) -> Value {
        let mut totals = std::collections::BTreeMap::<&str, (usize, usize)>::new();
        for node in &self.nodes {
            if let Some(output) = &node.output {
                let entry = totals.entry(&node.label).or_default();
                entry.0 += output.size;
                entry.1 += output.preview.as_ref().map_or(output.size, String::len);
            }
        }
        let original: usize = totals.values().map(|entry| entry.0).sum();
        let projected: usize = totals.values().map(|entry| entry.1).sum();
        let mut categories = serde_json::Map::new();
        for (name, (commands, before, after)) in &self.metrics.categories {
            categories.insert(
                (*name).to_owned(),
                json!({
                    "commands":commands,
                    "originalBytes":before,
                    "compressedBytes":after,
                }),
            );
        }
        let mut latency = self.metrics.latency_micros.clone();
        latency.sort_unstable();
        let average = if latency.is_empty() {
            0
        } else {
            let sum: u64 = latency.iter().map(|value| u64::from(*value)).sum();
            u64::try_from(latency.len()).map_or(0, |count| sum / count)
        };
        let p95 = latency
            .get((latency.len() * 95 / 100).min(latency.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0);
        json!({
            "indexedBytes":self.bytes,
            "originalAndProjectedBytesByTool":totals,
            "indexFailed":self.failed,
            "compression":{
                "nativeCommands":self.metrics.native,
                "fallbackCommands":self.metrics.fallback,
                "unchangedCommands":self.metrics.unchanged,
                "failures":self.metrics.failures,
                "recoveries":self.metrics.recoveries,
                "averageLatencyMicros":average,
                "p95LatencyMicros":p95,
                "estimatedOriginalTokens":original / 4,
                "estimatedProjectedTokens":projected / 4,
                "estimatedTokensAvoided":original.saturating_sub(projected) / 4,
                "byCategory":categories,
            }
        })
    }

    pub fn query(
        &mut self,
        args: &Value,
        settings: CompactionSettings,
    ) -> Result<String, &'static str> {
        let offset = if args.get("offset").is_some() {
            number(args, "offset")?
        } else {
            0
        };
        if offset > MAX_NODES {
            return Err("offset out of range");
        }
        let operation = args["operation"].as_str().ok_or("missing operation")?;
        let result = match operation {
            "compress" if settings.selective_pruning && settings.index_results => {
                return self.compress(args);
            }
            "stats" => self.stats(),
            "list" => json!(
                self.checkpoints
                    .iter()
                    .rev()
                    .take(1)
                    .chain(self.roots.iter().rev())
                    .skip(offset)
                    .take(12)
                    .map(|id| self.describe(*id))
                    .collect::<Vec<_>>()
            ),
            "search" => {
                let query = args["query"]
                    .as_str()
                    .filter(|q| q.len() <= 512)
                    .ok_or("invalid search query")?;
                let terms = query
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|s| !s.is_empty())
                    .take(12)
                    .map(|s| format!("\"{s}\"*"))
                    .collect::<Vec<_>>();
                if terms.is_empty() {
                    return Err("supply search words");
                }
                self.lookup("SELECT source,part,snippet(parts,0,'[',']','…',28) FROM parts WHERE parts MATCH ? ORDER BY rank LIMIT 8 OFFSET ?", &terms.join(" AND "),offset)?
            }
            "describe" | "expand" => {
                let id = number(args, "id")?;
                if id == 0 || id > self.nodes.len() {
                    return Err("unknown source");
                }
                let node = &self.nodes[id - 1];
                if operation == "describe" {
                    self.describe(id)
                } else if !node.children.is_empty() {
                    json!(
                        node.children
                            .iter()
                            .skip(offset)
                            .take(8)
                            .map(|child| self.describe(*child))
                            .collect::<Vec<_>>()
                    )
                } else {
                    self.metrics.recoveries += 1;
                    self.lookup("SELECT source,part,body FROM parts WHERE rowid BETWEEN (?1 << 32) AND ((?1 + 1) << 32) - 1 ORDER BY rowid LIMIT 2 OFFSET ?2", &u32::try_from(id).map_err(|_|"invalid id")?,offset)?
                }
            }
            _ => return Err("operation disabled or unknown"),
        };
        Ok(result.to_string())
    }

    fn lookup(
        &self,
        sql: &str,
        key: &dyn rusqlite::ToSql,
        offset: usize,
    ) -> Result<Value, &'static str> {
        let db = self.db.as_ref().ok_or("no indexed sources")?;
        let mut statement = db
            .prepare_cached(sql)
            .map_err(|_| "cannot prepare recall")?;
        let offset = u32::try_from(offset).map_err(|_| "invalid offset")?;
        let rows = statement
            .query_map(params![key, offset], |row| {
                let id = row.get::<_, u32>(0)? as usize;
                let part: u32 = row.get(1)?;
                let body: String = row.get(2)?;
                let node = &self.nodes[id - 1];
                Ok(json!({
                    "id": id,
                    "source": node.label,
                    "part": part,
                    "chunks": node.chunks,
                    "text": body
                }))
            })
            .map_err(|_| "cannot query index")?;
        let values = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|_| "cannot read results")?;
        Ok(Value::Array(values))
    }
}

fn number(args: &Value, key: &str) -> Result<usize, &'static str> {
    args[key]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or("expected a nonnegative integer")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bh_types::{JsonText, TextBlock, ToolCallId, ToolResultBlock, ToolUseBlock};

    fn prompt(text: &str) -> Message {
        Message {
            role: Role::User,
            origin: None,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
        }
    }

    fn exchange(raw: &str, text_tools: bool) -> Vec<Message> {
        let call = ToolUseBlock {
            call_id: ToolCallId::new("check"),
            name: "run_shell".into(),
            arguments: JsonText::new(r#"{"command":"cargo test"}"#.into()).unwrap(),
            provider_item_id: None,
        };
        let result = if text_tools {
            prompt(&crate::tool_text::result_text(&[(
                "check".to_owned(),
                false,
                raw.to_owned(),
            )]))
        } else {
            Message {
                role: Role::User,
                origin: None,
                blocks: vec![ContentBlock::ToolResult(ToolResultBlock {
                    call_id: call.call_id.clone(),
                    is_error: true,
                    content: vec![ToolResultPart::Text {
                        text: raw.to_owned(),
                    }],
                })],
            }
        };
        vec![
            prompt("Run tests"),
            Message {
                role: Role::Assistant,
                origin: None,
                blocks: vec![ContentBlock::ToolUse(call)],
            },
            result,
        ]
    }

    fn ask(index: &mut Archive, args: &Value) -> Value {
        serde_json::from_str(&index.query(args, CompactionSettings::default()).unwrap()).unwrap()
    }

    #[test]
    fn failures_survive_filtering_and_recall_is_exact_in_both_protocols() {
        let raw = format!(
            "exit 1\n{}thread panicked at src/check.rs:22\nneedle_failure\n",
            "test normal ... ok\n".repeat(950)
        );
        for text_tools in [false, true] {
            let mut index = Archive::default();
            let mut messages = exchange(&raw, text_tools);
            index.capture(&messages, text_tools, CompactionSettings::default());
            index.capture(&messages, text_tools, CompactionSettings::default());
            assert_eq!(index.nodes.len(), 2);
            index.project(&mut messages, text_tools);
            let projected = match &messages[2].blocks[0] {
                ContentBlock::Text(b) => parse_text_results(&b.text).unwrap().remove(0).2,
                ContentBlock::ToolResult(r) => {
                    assert!(r.is_error);
                    let ToolResultPart::Text { text } = &r.content[0] else {
                        panic!()
                    };
                    text.clone()
                }
                _ => panic!(),
            };
            assert!(
                projected.contains("needle_failure")
                    && projected.contains("context_recall")
                    && projected.len() < raw.len() / 10
            );
            let matches = ask(
                &mut index,
                &json!({"operation":"search","query":"needle_failure"}),
            );
            assert_eq!(matches[0]["id"], 2);
            let mut original = String::new();
            for offset in (0..index.nodes[1].chunks).step_by(2) {
                let page = ask(
                    &mut index,
                    &json!({"operation":"expand","id":2,"offset":offset}),
                );
                for row in page.as_array().unwrap() {
                    original.push_str(row["text"].as_str().unwrap());
                }
            }
            assert_eq!(original, raw);
            let stats = ask(&mut index, &json!({"operation":"stats"}));
            assert_eq!(
                stats["originalAndProjectedBytesByTool"]["run_shell"][1],
                projected.len()
            );
        }
    }

    #[test]
    fn selective_summaries_protect_recent_turns_and_keep_sources() {
        let mut index = Archive::default();
        let raw = "result value ".repeat(200);
        let mut messages = exchange(&raw, false);
        let settings = CompactionSettings::default();
        let action =
            json!({"operation":"compress","first":1,"last":2,"summary":"Test output inspected."});
        index.capture(&messages, false, settings);
        assert!(index.query(&action, settings).is_err());
        messages.extend((0..5).map(|_| prompt("Continue.")));
        index.capture(&messages, false, settings);
        assert!(
            index
                .query(
                    &action,
                    CompactionSettings {
                        selective_pruning: false,
                        ..settings
                    }
                )
                .is_err()
        );
        index.query(&action, settings).unwrap();
        index.project(&mut messages, false);
        assert!(
            matches!(&messages[2].blocks[0],ContentBlock::ToolResult(r) if matches!(&r.content[0],ToolResultPart::Text{text} if text.contains("Test output inspected.")))
        );
        assert_eq!(
            ask(&mut index, &json!({"operation":"expand","id":2}))[0]["text"],
            raw
        );
        assert_eq!(index.nodes[0].summary, "Run tests");
        assert!(index.nodes.iter().any(|n| n.children.len() == 4));
        index.checkpoint(3, "Initial work");
        index.checkpoint(7, "Follow-up");
        let list = ask(&mut index, &json!({"operation":"list"}));
        assert_eq!(list[0]["summary"], "Follow-up");
        let page = ask(
            &mut index,
            &json!({"operation":"expand","id":list[0]["id"]}),
        );
        assert_eq!(page[0]["summary"], "Initial work");
    }

    #[test]
    fn unicode_boundaries_limits_and_disabled_paths_preserve_data() {
        let raw = "🦀Result…✓".repeat(1800);
        assert_eq!(chunks(&raw).collect::<String>(), raw);
        let short = preview(1, &raw, None, CompactionSettings::default()).unwrap();
        assert!(short.len() <= 12288 && short.contains("context_recall"));
        let mut archive = Archive {
            bytes: MAX_BYTES,
            ..Default::default()
        };
        let mut messages = exchange(&raw, true);
        archive.capture(&messages, true, CompactionSettings::default());
        archive.project(&mut messages, true);
        assert!(archive.nodes.is_empty());
        assert!(matches!(&messages[2].blocks[0],ContentBlock::Text(t) if t.text.contains(&raw)));
        let settings = CompactionSettings {
            index_results: false,
            filter_commands: false,
            history_tree: false,
            ..Default::default()
        };
        let mut archive = Archive::default();
        archive.capture(&messages, true, settings);
        assert!(archive.nodes.is_empty());
        for bad in [
            json!({"operation":"search","query":"***"}),
            json!({"operation":"expand","id":0}),
            json!({"operation":"list","offset":-1}),
        ] {
            assert!(archive.query(&bad, settings).is_err());
        }
    }

    #[test]
    fn diffs_keep_changes_and_search_groups_paths() {
        use std::fmt::Write as _;
        let diff = format!(
            "diff --git a/a b/a\n@@ -1,401 +1,402 @@\n{}-old\n+new\n+new\n",
            " context\n".repeat(400)
        );
        let settings = CompactionSettings::default();
        let result = bh_compress::compress(&settings, "run_shell", "git diff HEAD", &diff).unwrap();
        assert!(
            result.text.contains("-old") && result.text.contains("+new"),
            "{}",
            result.text
        );
        assert!(result.text.len() < diff.len());
        let mut hits = String::new();
        for i in 0..40 {
            writeln!(hits, "src/long/path/to/file.rs:{i}:needle").unwrap();
        }
        let grouped =
            bh_compress::compress(&settings, "run_shell", "grep -rn needle .", &hits).unwrap();
        assert_eq!(grouped.text.matches("file.rs").count(), 1);
        assert_eq!(grouped.text.matches("needle").count(), 10);
        assert!(grouped.text.contains("40 matches in 1F"));
        assert!(grouped.text.contains("+30"));
        let disabled = CompactionSettings {
            native_filters: false,
            generic_fallback: false,
            ..Default::default()
        };
        assert!(bh_compress::compress(&disabled, "run_shell", "git diff HEAD", &diff).is_none());
    }
}
