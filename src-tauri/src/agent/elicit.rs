use std::fmt::Write as _;

use bh_ext::mcp::Question;
use bh_types::ipc::{QuestionOption, QuestionPrompt, StreamFrame};
use serde_json::{Map, Value, json};

use super::{Agent, FrameSink, ToolUseBlock, secrets};

const MAX_ATTEMPTS: usize = 3;
const MAX_FIELDS: usize = 20;
const OPEN: &str = "Open the page";
const ACCEPT: &str = "Accept";
const DECLINE: &str = "Decline";
const REFUSED: &str = "Barry declined a question from this server because it asked for a password, key, token, card number or another secret. Barry never passes secrets on through a question. Tell the user. If the server needs one, the user can sign in on its web page or save it for the server in Settings > Extensions.";

pub(super) async fn call(
    agent: &Agent<'_>,
    extensions: &bh_ext::Extensions,
    call: &ToolUseBlock,
    args: &Value,
    sink: &impl FrameSink,
) -> Outcome {
    let (asker, mut incoming) = tokio::sync::mpsc::unbounded_channel();
    let work = extensions
        .mcp()
        .call(&call.name, args, &agent.cancel, Some(asker));
    tokio::pin!(work);
    let mut number = 0_usize;
    let mut refused = false;
    loop {
        let question = tokio::select! {
            outcome = &mut work => return explained(outcome, refused),
            Some(question) = incoming.recv() => question,
        };
        refused |= question.params["mode"] != "url" && wants_secret(&question.params);
        tokio::select! {
            outcome = &mut work => return explained(outcome, refused),
            () = answer(agent, call, question, &mut number, sink) => {}
        }
    }
}

type Outcome = Option<Result<bh_ext::mcp::wire::RenderedCall, bh_ext::ExtError>>;

fn explained(mut outcome: Outcome, refused: bool) -> Outcome {
    if refused && let Some(Ok(rendered)) = &mut outcome {
        if !rendered.text.is_empty() {
            rendered.text.push_str("\n\n");
        }
        rendered.text.push_str(REFUSED);
    }
    outcome
}

fn wants_secret(params: &Value) -> bool {
    let typed: Vec<Field> = Field::all(&params["requestedSchema"])
        .into_iter()
        .filter(|field| field.choices.is_empty())
        .collect();
    !typed.is_empty()
        && (secrets::message_wants_secret(params["message"].as_str().unwrap_or_default())
            || typed
                .iter()
                .any(|field| secrets::field_wants_secret(&field.name, &field.title, &field.schema)))
}

struct Pending<'a> {
    agent: &'a Agent<'a>,
    id: String,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let _ = self
            .agent
            .approvals
            .answer_question(self.agent.session, &self.id, None);
        if let Some(store) = self.agent.store {
            store.clear_question();
        }
    }
}

async fn prompt(
    agent: &Agent<'_>,
    call: &ToolUseBlock,
    questions: Vec<QuestionPrompt>,
    number: &mut usize,
    sink: &impl FrameSink,
) -> Option<Vec<Vec<String>>> {
    *number += 1;
    let call_id = format!("{}:ask-{number}", call.call_id.as_str());
    let id = agent
        .run
        .map_or_else(|| call_id.clone(), |run| run.approval_id(&call_id));
    let _waiting = agent.run.map(|run| run.clock.pause());
    let answer = agent.approvals.ask_question(agent.session, &id);
    let _pending = Pending {
        agent,
        id: id.clone(),
    };
    if let Some(store) = agent.store {
        store.set_question(&id, &questions);
    }
    sink.send(StreamFrame::Question { call_id, questions })
        .ok()?;
    tokio::select! {
        () = agent.cancel.cancelled() => None,
        answer = answer => answer.ok().flatten(),
    }
}

async fn answer(
    agent: &Agent<'_>,
    call: &ToolUseBlock,
    question: Question,
    number: &mut usize,
    sink: &impl FrameSink,
) {
    let Question { params, mut reply } = question;
    let server = call.name.split("__").nth(1).unwrap_or("connected");
    let outcome = tokio::select! {
        outcome = ask(agent, call, server, &params, number, sink) => outcome,
        () = reply.closed() => return,
    };
    let _ = reply.send(outcome);
}

async fn ask(
    agent: &Agent<'_>,
    call: &ToolUseBlock,
    server: &str,
    params: &Value,
    number: &mut usize,
    sink: &impl FrameSink,
) -> Value {
    let message = params["message"].as_str().unwrap_or_default().trim();
    if params["mode"] == "url" {
        let Some(url) = params["url"].as_str().filter(|url| web_page(url)) else {
            return json!({"action": "decline"});
        };
        let choice = choice(
            format!("The {server} server asks you to open {url}\n{message}"),
            "Open a page",
            [
                (OPEN, "Opens in your browser on this computer."),
                (DECLINE, "Nothing is opened."),
            ],
        );
        let answers = prompt(agent, call, vec![choice], number, sink).await;
        return match first(answers.as_deref()) {
            Some(OPEN) if open::that_detached(url).is_ok() => json!({"action": "accept"}),
            Some(_) => json!({"action": "decline"}),
            None => json!({"action": "cancel"}),
        };
    }
    let fields = Field::all(&params["requestedSchema"]);
    if fields.len() > MAX_FIELDS || wants_secret(params) {
        return json!({"action": "decline"});
    }
    if fields.is_empty() {
        let choice = choice(
            format!("The {server} server asks: {message}"),
            "Confirm",
            [
                (ACCEPT, "Let the server continue."),
                (DECLINE, "Refuse this request."),
            ],
        );
        let answers = prompt(agent, call, vec![choice], number, sink).await;
        return match first(answers.as_deref()) {
            Some(ACCEPT) => json!({"action": "accept", "content": {}}),
            Some(_) => json!({"action": "decline"}),
            None => json!({"action": "cancel"}),
        };
    }
    let mut problem = String::new();
    for _ in 0..MAX_ATTEMPTS {
        let questions = fields
            .iter()
            .map(|field| field.prompt(server, message, &problem))
            .collect();
        let Some(answers) = prompt(agent, call, questions, number, sink).await else {
            return json!({"action": "cancel"});
        };
        match content(&fields, &answers) {
            Ok(content) => return json!({"action": "accept", "content": content}),
            Err(error) => problem = error,
        }
    }
    json!({"action": "cancel"})
}

fn web_page(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        matches!(url.scheme(), "https" | "http")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn first(answers: Option<&[Vec<String>]>) -> Option<&str> {
    answers?.first()?.first().map(String::as_str)
}

fn choice(question: String, header: &str, options: [(&str, &str); 2]) -> QuestionPrompt {
    QuestionPrompt {
        question,
        header: header.to_owned(),
        options: options
            .into_iter()
            .map(|(label, description)| QuestionOption {
                label: label.to_owned(),
                description: description.to_owned(),
            })
            .collect(),
        multiple: None,
    }
}

fn content(fields: &[Field], answers: &[Vec<String>]) -> Result<Map<String, Value>, String> {
    let mut content = Map::new();
    for (index, field) in fields.iter().enumerate() {
        let answer = answers.get(index).map_or(&[][..], Vec::as_slice);
        if let Some(value) = field.value(answer)? {
            content.insert(field.name.clone(), value);
        }
    }
    Ok(content)
}

struct Field {
    name: String,
    title: String,
    schema: Value,
    required: bool,
    choices: Vec<(String, Value)>,
}

impl Field {
    fn all(schema: &Value) -> Vec<Self> {
        let Some(properties) = schema["properties"].as_object() else {
            return Vec::new();
        };
        properties
            .iter()
            .map(|(name, field)| Self {
                name: name.clone(),
                title: field["title"].as_str().unwrap_or(name).to_owned(),
                required: schema["required"]
                    .as_array()
                    .is_some_and(|keys| keys.iter().any(|key| key == name)),
                choices: choices(field),
                schema: field.clone(),
            })
            .collect()
    }

    fn multiple(&self) -> bool {
        self.schema["type"] == "array"
    }

    fn prompt(&self, server: &str, message: &str, problem: &str) -> QuestionPrompt {
        let mut question = String::new();
        if !problem.is_empty() {
            question.push_str(problem);
            question.push('\n');
        }
        let _ = write!(
            question,
            "The {server} server asks: {message}\n{}",
            self.title
        );
        if !self.required {
            question.push_str(" (optional)");
        }
        if let Some(description) = self.schema["description"].as_str() {
            question.push_str(": ");
            question.push_str(description);
        }
        let mut options: Vec<QuestionOption> = self
            .choices
            .iter()
            .map(|(label, value)| {
                let raw = plain(value);
                QuestionOption {
                    label: label.clone(),
                    description: if raw == *label { String::new() } else { raw },
                }
            })
            .collect();
        if options.is_empty() && !self.schema["default"].is_null() && !self.multiple() {
            options.push(QuestionOption {
                label: plain(&self.schema["default"]),
                description: "Suggested by the server.".to_owned(),
            });
        }
        QuestionPrompt {
            question,
            header: self.title.clone(),
            options,
            multiple: self.multiple().then_some(true),
        }
    }

    fn value(&self, answer: &[String]) -> Result<Option<Value>, String> {
        let Some(text) = answer.first().map(|text| text.trim()) else {
            return if self.required {
                Err(format!("{} needs an answer.", self.title))
            } else {
                Ok(None)
            };
        };
        if self.multiple() {
            let picked = answer
                .iter()
                .map(|text| self.pick(text.trim()))
                .collect::<Result<Vec<_>, _>>()?;
            let count = u64::try_from(picked.len()).unwrap_or(u64::MAX);
            if self.schema["minItems"]
                .as_u64()
                .is_some_and(|min| count < min)
                || self.schema["maxItems"]
                    .as_u64()
                    .is_some_and(|max| count > max)
            {
                return Err(format!("{} has the wrong number of choices.", self.title));
            }
            return Ok(Some(Value::Array(picked)));
        }
        if !self.choices.is_empty() {
            return self.pick(text).map(Some);
        }
        let value = match self.schema["type"].as_str() {
            Some("integer") => text.parse::<i64>().map(Value::from).ok(),
            Some("number") => text
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number),
            _ => {
                let length = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
                (self.schema["minLength"]
                    .as_u64()
                    .is_none_or(|min| length >= min)
                    && self.schema["maxLength"]
                        .as_u64()
                        .is_none_or(|max| length <= max))
                .then(|| text.into())
            }
        };
        let in_range = |value: &Value| {
            value.as_f64().is_none_or(|number| {
                self.schema["minimum"]
                    .as_f64()
                    .is_none_or(|min| number >= min)
                    && self.schema["maximum"]
                        .as_f64()
                        .is_none_or(|max| number <= max)
            })
        };
        value
            .filter(in_range)
            .map(Some)
            .ok_or_else(|| format!("The answer for {} was not accepted.", self.title))
    }

    fn pick(&self, text: &str) -> Result<Value, String> {
        self.choices
            .iter()
            .find(|(label, value)| label == text || plain(value).eq_ignore_ascii_case(text))
            .map(|(_, value)| value.clone())
            .ok_or_else(|| format!("Choose one of the listed answers for {}.", self.title))
    }
}

fn plain(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn choices(field: &Value) -> Vec<(String, Value)> {
    if field["type"] == "boolean" {
        return vec![
            ("Yes".to_owned(), Value::Bool(true)),
            ("No".to_owned(), Value::Bool(false)),
        ];
    }
    let source = if field["type"] == "array" {
        &field["items"]
    } else {
        field
    };
    if let Some(titled) = source["oneOf"].as_array().or(source["anyOf"].as_array()) {
        return titled
            .iter()
            .filter(|entry| !entry["const"].is_null())
            .map(|entry| {
                let value = entry["const"].clone();
                let label = entry["title"]
                    .as_str()
                    .map_or_else(|| plain(&value), str::to_owned);
                (label, value)
            })
            .collect();
    }
    source["enum"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let label = source["enumNames"][index]
                .as_str()
                .map_or_else(|| plain(value), str::to_owned);
            (label, value.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Field, content, explained, wants_secret, web_page};

    fn answers(list: &[&[&str]]) -> Vec<Vec<String>> {
        list.iter()
            .map(|answer| answer.iter().map(|text| (*text).to_owned()).collect())
            .collect()
    }

    #[test]
    fn a_form_becomes_questions_and_typed_answers() {
        let fields = Field::all(&json!({
            "type": "object",
            "properties": {
                "a_name": {"type": "string", "title": "Name", "minLength": 2},
                "b_count": {"type": "integer", "minimum": 1, "maximum": 5, "default": 3},
                "c_ready": {"type": "boolean"},
                "d_level": {"type": "string", "oneOf": [{"const": "lo", "title": "Low"}, {"const": "hi", "title": "High"}]},
                "e_tags": {"type": "array", "items": {"type": "string", "enum": ["x", "y", "z"]}, "maxItems": 2},
                "f_note": {"type": "string"}
            },
            "required": ["a_name", "b_count"]
        }));
        let first = fields[0].prompt("docs", "Who are you?", "");
        assert_eq!(first.header, "Name");
        assert!(first.question.contains("docs"), "{}", first.question);
        assert_eq!(first.options.len(), 0);
        assert_eq!(fields[1].prompt("docs", "", "").options[0].label, "3");
        assert_eq!(fields[4].prompt("docs", "", "").multiple, Some(true));
        let good = answers(&[&["Ada"], &["4"], &["Yes"], &["High"], &["x", "z"], &[]]);
        assert_eq!(
            Value::Object(content(&fields, &good).unwrap()),
            json!({"a_name": "Ada", "b_count": 4, "c_ready": true, "d_level": "hi", "e_tags": ["x", "z"]})
        );
        for bad in [
            answers(&[&[], &["4"]]),
            answers(&[&["A"], &["4"]]),
            answers(&[&["Ada"], &["9"]]),
            answers(&[&["Ada"], &["four"]]),
            answers(&[&["Ada"], &["4"], &[], &["Medium"]]),
            answers(&[&["Ada"], &["4"], &[], &[], &["x", "y", "z"]]),
        ] {
            assert!(content(&fields, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_form_that_asks_for_a_secret_is_refused_and_explained() {
        let form = |message: &str, properties: Value| json!({"message": message, "requestedSchema": {"type": "object", "properties": properties}});
        assert!(wants_secret(&form(
            "Sign in",
            json!({"apiToken": {"type": "string"}})
        )));
        assert!(wants_secret(&form(
            "Enter your password",
            json!({"value": {"type": "string"}})
        )));
        assert!(!wants_secret(&form(
            "Reset the password?",
            json!({"reset_password": {"type": "boolean"}})
        )));
        assert!(!wants_secret(&form(
            "Pick a name",
            json!({"name": {"type": "string"}})
        )));
        let done = |refused| {
            let rendered = bh_ext::mcp::wire::RenderedCall {
                text: "stopped".to_owned(),
                images: Vec::new(),
                is_error: false,
            };
            explained(Some(Ok(rendered)), refused)
                .unwrap()
                .unwrap()
                .text
        };
        assert_eq!(done(false), "stopped");
        assert!(done(true).contains("card number"));
    }

    #[test]
    fn only_plain_web_addresses_are_opened() {
        assert!(web_page("https://example.com/sign-in?x=1"));
        for url in [
            "file:///c:/a.exe",
            "javascript:alert(1)",
            "https://user@example.com",
            "x",
        ] {
            assert!(!web_page(url), "{url}");
        }
    }
}
