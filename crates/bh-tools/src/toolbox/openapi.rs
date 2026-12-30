use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde_json::Value;

use super::{ToolError, invalid};

const METHODS: [&str; 7] = ["get", "post", "put", "patch", "delete", "head", "options"];
const TS_WORDS: [&str; 24] = [
    "await", "break", "case", "class", "const", "default", "delete", "do", "else", "enum",
    "export", "extends", "for", "function", "if", "import", "in", "new", "return", "switch",
    "this", "typeof", "void", "with",
];
const PY_WORDS: [&str; 26] = [
    "and", "as", "assert", "async", "await", "class", "def", "del", "elif", "else", "except",
    "for", "from", "global", "if", "import", "in", "is", "lambda", "not", "or", "pass", "raise",
    "return", "with", "yield",
];

struct Request {
    name: String,
    about: String,
    method: String,
    path: String,
    parameters: Vec<Parameter>,
    body: Option<(Value, bool)>,
    answer: Value,
}

struct Parameter {
    name: String,
    label: String,
    place: String,
    needed: bool,
    schema: Value,
}

fn resolve<'a>(document: &'a Value, value: &'a Value) -> &'a Value {
    let mut value = value;
    for _ in 0..8 {
        let Some(found) = value["$ref"]
            .as_str()
            .and_then(|place| place.strip_prefix('#'))
            .and_then(|place| document.pointer(place))
        else {
            break;
        };
        value = found;
    }
    value
}

fn parts(text: &str) -> Vec<String> {
    let letters: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut word = String::new();
    for (index, letter) in letters.iter().enumerate() {
        if !letter.is_ascii_alphanumeric() {
            found.push(std::mem::take(&mut word));
            continue;
        }
        let before = index.checked_sub(1).map(|index| letters[index]);
        let after = letters.get(index + 1);
        let starts = letter.is_ascii_uppercase()
            && before.is_some_and(|before| {
                before.is_ascii_lowercase()
                    || before.is_ascii_digit()
                    || (before.is_ascii_uppercase() && after.is_some_and(char::is_ascii_lowercase))
            });
        if starts {
            found.push(std::mem::take(&mut word));
        }
        word.push(letter.to_ascii_lowercase());
    }
    found.push(word);
    found.retain(|word| !word.is_empty());
    found
}

fn snake(text: &str) -> String {
    safe(&parts(text).join("_"), &PY_WORDS)
}

fn pascal(text: &str) -> String {
    let name: String = parts(text)
        .iter()
        .map(|part| {
            let (head, rest) = part.split_at(1);
            head.to_ascii_uppercase() + rest
        })
        .collect();
    safe(&name, &[])
}

fn camel(text: &str) -> String {
    let name = pascal(text);
    let (head, rest) = name.split_at(1);
    safe(&(head.to_ascii_lowercase() + rest), &TS_WORDS)
}

fn safe(name: &str, words: &[&str]) -> String {
    if name.is_empty() {
        "unnamed".to_owned()
    } else if name.starts_with(|c: char| c.is_ascii_digit()) || words.contains(&name) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

fn requests(document: &Value) -> Result<Vec<Request>, ToolError> {
    let paths = document["paths"]
        .as_object()
        .ok_or_else(|| invalid("the file has no paths, so it is not an OpenAPI description"))?;
    if document["openapi"]
        .as_str()
        .is_none_or(|v| !v.starts_with('3'))
    {
        return Err(invalid("only OpenAPI 3 descriptions are supported"));
    }
    let mut used = BTreeSet::new();
    let mut found = Vec::new();
    for (path, item) in paths {
        let item = resolve(document, item);
        for method in METHODS {
            let operation = &item[method];
            if !operation.is_object() {
                continue;
            }
            let wanted = operation["operationId"]
                .as_str()
                .map_or_else(|| format!("{method} {path}"), str::to_owned);
            let mut name = wanted.clone();
            let mut turn = 2;
            while !used.insert(snake(&name)) {
                name = format!("{wanted} {turn}");
                turn += 1;
            }
            let shared = item["parameters"].as_array().into_iter().flatten();
            let own = operation["parameters"].as_array().into_iter().flatten();
            let mut parameters: Vec<Parameter> = Vec::new();
            for entry in shared.chain(own).map(|entry| resolve(document, entry)) {
                let (Some(name), Some(place)) = (entry["name"].as_str(), entry["in"].as_str())
                else {
                    continue;
                };
                if !matches!(place, "path" | "query" | "header") {
                    continue;
                }
                parameters.retain(|kept| kept.name != name || kept.place != place);
                parameters.push(Parameter {
                    name: name.to_owned(),
                    label: name.to_owned(),
                    place: place.to_owned(),
                    needed: place == "path" || entry["required"] == true,
                    schema: entry["schema"].clone(),
                });
            }
            parameters.sort_by_key(|parameter| !parameter.needed);
            let mut labels = BTreeSet::from(["body".to_owned(), "self".to_owned()]);
            for parameter in &mut parameters {
                if !labels.insert(snake(&parameter.label)) {
                    parameter.label = format!("{} {}", parameter.name, parameter.place);
                    labels.insert(snake(&parameter.label));
                }
            }
            let body = resolve(document, &operation["requestBody"]);
            let answer = operation["responses"]
                .as_object()
                .into_iter()
                .flatten()
                .find(|(code, _)| code.starts_with('2'))
                .map_or_default(|(_, answer)| {
                    resolve(document, answer)["content"]["application/json"]["schema"].clone()
                });
            found.push(Request {
                name,
                about: operation["summary"]
                    .as_str()
                    .or_else(|| operation["description"].as_str())
                    .unwrap_or_default()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                method: method.to_ascii_uppercase(),
                path: path.clone(),
                parameters,
                body: body["content"]["application/json"]["schema"]
                    .is_object()
                    .then(|| {
                        (
                            body["content"]["application/json"]["schema"].clone(),
                            body["required"] == true,
                        )
                    }),
                answer,
            });
        }
    }
    if found.is_empty() {
        return Err(invalid("the description holds no requests"));
    }
    Ok(found)
}

fn kinds(schema: &Value) -> (Vec<&str>, bool) {
    let mut kinds: Vec<&str> = match &schema["type"] {
        Value::String(kind) => vec![kind],
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        _ if schema["properties"].is_object() => vec!["object"],
        _ => Vec::new(),
    };
    let empty = schema["nullable"] == true || kinds.contains(&"null");
    kinds.retain(|kind| *kind != "null");
    (kinds, empty)
}

fn joined(items: Vec<String>, mark: &str, none: &str) -> String {
    let mut seen = Vec::new();
    for item in items {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    if seen.is_empty() {
        none.to_owned()
    } else {
        seen.join(mark)
    }
}

fn type_of(schema: &Value, python: bool, depth: usize) -> String {
    let any = if python { "Any" } else { "unknown" };
    if depth > 12 {
        return any.to_owned();
    }
    let inner = |schema: &Value| type_of(schema, python, depth + 1);
    if let Some(place) = schema["$ref"].as_str() {
        let name = pascal(place.rsplit('/').next().unwrap_or_default());
        return if python { quoted(&name) } else { name };
    }
    let several = |key: &str| {
        schema[key]
            .as_array()
            .map(|items| items.iter().map(inner).collect::<Vec<_>>())
    };
    if let Some(items) = schema["enum"].as_array() {
        let shown: Vec<String> = items.iter().map(literal(python)).collect();
        return if python {
            format!("Literal[{}]", joined(shown, ", ", "None"))
        } else {
            joined(shown, " | ", any)
        };
    }
    if let Some(items) = several("oneOf").or_else(|| several("anyOf")) {
        return if python {
            format!("Union[{}]", joined(items, ", ", any))
        } else {
            format!("({})", joined(items, " | ", any))
        };
    }
    if let Some(items) = several("allOf") {
        return if python {
            if items.len() == 1 {
                items.into_iter().next().unwrap_or_default()
            } else {
                "Dict[str, Any]".to_owned()
            }
        } else {
            format!("({})", joined(items, " & ", any))
        };
    }
    let (kinds, empty) = kinds(schema);
    let mut shown: Vec<String> = kinds
        .iter()
        .map(|kind| match (*kind, python) {
            ("string", false) => "string".to_owned(),
            ("string", true) => "str".to_owned(),
            ("integer", true) => "int".to_owned(),
            ("number", true) => "float".to_owned(),
            ("integer" | "number", false) => "number".to_owned(),
            ("boolean", false) => "boolean".to_owned(),
            ("boolean", true) => "bool".to_owned(),
            ("array", false) => format!("Array<{}>", inner(&schema["items"])),
            ("array", true) => format!("List[{}]", inner(&schema["items"])),
            ("object", _) => object(schema, python, depth),
            _ => any.to_owned(),
        })
        .collect();
    if empty {
        shown.push(if python { "None" } else { "null" }.to_owned());
    }
    if python && shown.len() > 1 {
        format!("Union[{}]", shown.join(", "))
    } else {
        joined(shown, " | ", any)
    }
}

fn literal(python: bool) -> impl Fn(&Value) -> String {
    move |value| match value {
        Value::Null if python => "None".to_owned(),
        Value::Bool(true) if python => "True".to_owned(),
        Value::Bool(false) if python => "False".to_owned(),
        value => value.to_string(),
    }
}

fn object(schema: &Value, python: bool, depth: usize) -> String {
    let extra = &schema["additionalProperties"];
    let value = if extra.is_object() {
        type_of(extra, python, depth + 1)
    } else if python {
        "Any".to_owned()
    } else {
        "unknown".to_owned()
    };
    if python {
        return format!("Dict[str, {value}]");
    }
    let Some(fields) = schema["properties"].as_object() else {
        return format!("Record<string, {value}>");
    };
    format!("{{ {} }}", ts_fields(schema, fields, depth).join("; "))
}

fn needed(schema: &Value, name: &str) -> bool {
    schema["required"]
        .as_array()
        .is_some_and(|names| names.iter().any(|item| item == name))
}

fn ts_fields(schema: &Value, fields: &serde_json::Map<String, Value>, depth: usize) -> Vec<String> {
    fields
        .iter()
        .map(|(name, field)| {
            format!(
                "{}{}: {}",
                quoted(name),
                if needed(schema, name) { "" } else { "?" },
                type_of(field, false, depth + 1)
            )
        })
        .collect()
}

pub(super) fn client(document: &Value, language: &str) -> Result<(String, usize), ToolError> {
    let requests = requests(document)?;
    let base = document["servers"][0]["url"].as_str().unwrap_or_default();
    let schemas = document["components"]["schemas"].as_object();
    let text = if language == "python" {
        python(&requests, base, schemas)
    } else {
        typescript(&requests, base, schemas)
    };
    Ok((text, requests.len()))
}

fn ts_path(path: &str, parameters: &[Parameter]) -> String {
    let escaped = path
        .replace('\\', "\\\\")
        .replace('`', "\\`")
        .replace('$', "\\$");
    super::fixed(r"\{([^{}]+)\}")
        .replace_all(&escaped, |found: &regex::Captures<'_>| {
            let label = parameters
                .iter()
                .find(|parameter| parameter.place == "path" && parameter.name == found[1])
                .map_or(&found[1], |parameter| parameter.label.as_str());
            format!("${{encodeURIComponent(String({}))}}", camel(label))
        })
        .into_owned()
}

fn typescript(
    requests: &[Request],
    base: &str,
    schemas: Option<&serde_json::Map<String, Value>>,
) -> String {
    let mut text = String::new();
    for (name, schema) in schemas.into_iter().flatten() {
        let name = pascal(name);
        match schema["properties"].as_object() {
            Some(fields) if schema["allOf"].is_null() => {
                let _ = writeln!(text, "export interface {name} {{");
                for field in ts_fields(schema, fields, 0) {
                    let _ = writeln!(text, "  {field};");
                }
                text.push_str("}\n\n");
            }
            _ => {
                let _ = writeln!(
                    text,
                    "export type {name} = {};\n",
                    type_of(schema, false, 0)
                );
            }
        }
    }
    let _ = write!(
        text,
        "export class ApiError extends Error {{\n  constructor(readonly status: number, readonly body: string) {{\n    super(`The server answered with ${{status}}`);\n  }}\n}}\n\nexport class Client {{\n  constructor(\n    private readonly baseUrl: string = {},\n    private readonly headers: Record<string, string> = {{}},\n  ) {{}}\n\n  private async send(method: string, path: string, query: Record<string, unknown>, headers: Record<string, unknown>, body?: unknown): Promise<unknown> {{\n    const search = new URLSearchParams();\n    for (const [name, value] of Object.entries(query)) {{\n      if (value === undefined || value === null) continue;\n      for (const item of Array.isArray(value) ? value : [value]) search.append(name, String(item));\n    }}\n    const all: Record<string, string> = {{ accept: \"application/json\", ...this.headers }};\n    for (const [name, value] of Object.entries(headers)) {{\n      if (value !== undefined && value !== null) all[name] = String(value);\n    }}\n    if (body !== undefined) all[\"content-type\"] = \"application/json\";\n    const suffix = search.toString();\n    const response = await fetch(this.baseUrl.replace(/\\/$/, \"\") + path + (suffix ? `?${{suffix}}` : \"\"), {{\n      method,\n      headers: all,\n      body: body === undefined ? undefined : JSON.stringify(body),\n    }});\n    const text = await response.text();\n    if (!response.ok) throw new ApiError(response.status, text);\n    return text ? JSON.parse(text) : undefined;\n  }}\n",
        quoted(base)
    );
    for request in requests {
        let mut inputs = Vec::new();
        let mut later = Vec::new();
        for parameter in &request.parameters {
            let kind = type_of(&parameter.schema, false, 0);
            if parameter.needed {
                inputs.push(format!("{}: {kind}", camel(&parameter.label)));
            } else {
                later.push(format!("{}?: {kind}", camel(&parameter.label)));
            }
        }
        if let Some((schema, needed)) = &request.body {
            let kind = type_of(schema, false, 0);
            if *needed {
                inputs.push(format!("body: {kind}"));
            } else {
                later.insert(0, format!("body?: {kind}"));
            }
        }
        inputs.extend(later);
        let pick = |place: &str| {
            let rows: Vec<String> = request
                .parameters
                .iter()
                .filter(|parameter| parameter.place == place)
                .map(|parameter| {
                    format!("{}: {}", quoted(&parameter.name), camel(&parameter.label))
                })
                .collect();
            if rows.is_empty() {
                "{}".to_owned()
            } else {
                format!("{{ {} }}", rows.join(", "))
            }
        };
        let answer = if request.answer.is_object() {
            type_of(&request.answer, false, 0)
        } else {
            "void".to_owned()
        };
        if !request.about.is_empty() {
            let _ = write!(text, "\n  /** {} */", request.about.replace("*/", "* /"));
        }
        let _ = write!(
            text,
            "\n  async {}({}): Promise<{answer}> {{\n    return (await this.send(\"{}\", `{}`, {}, {}{})) as {answer};\n  }}\n",
            camel(&request.name),
            inputs.join(", "),
            request.method,
            ts_path(&request.path, &request.parameters),
            pick("query"),
            pick("header"),
            if request.body.is_some() { ", body" } else { "" }
        );
    }
    text.push_str("}\n");
    text
}

fn python(
    requests: &[Request],
    base: &str,
    schemas: Option<&serde_json::Map<String, Value>>,
) -> String {
    let mut text = "import json\nimport urllib.error\nimport urllib.parse\nimport urllib.request\nfrom typing import Any, Dict, List, Literal, Optional, TypedDict, Union\n\n".to_owned();
    for (name, schema) in schemas.into_iter().flatten() {
        let name = pascal(name);
        match schema["properties"].as_object() {
            Some(fields) if schema["allOf"].is_null() => {
                let rows: Vec<String> = fields
                    .iter()
                    .map(|(field, inner)| {
                        format!("    {}: {},", quoted(field), type_of(inner, true, 0))
                    })
                    .collect();
                let _ = write!(
                    text,
                    "\n{name} = TypedDict(\"{name}\", {{\n{}\n}}, total=False)\n",
                    rows.join("\n")
                );
            }
            _ => {
                let _ = write!(text, "\n{name} = {}\n", type_of(schema, true, 0));
            }
        }
    }
    let _ = write!(
        text,
        "\n\nclass ApiError(Exception):\n    def __init__(self, status: int, body: str) -> None:\n        super().__init__(f\"The server answered with {{status}}\")\n        self.status = status\n        self.body = body\n\n\nclass Client:\n    def __init__(self, base_url: str = {}, headers: Optional[Dict[str, str]] = None, timeout: float = 30.0) -> None:\n        self.base_url = base_url.rstrip(\"/\")\n        self.headers = headers or {{}}\n        self.timeout = timeout\n\n    def _send(self, method: str, path: str, query: Dict[str, Any], headers: Dict[str, Any], body: Any = None) -> Any:\n        search = urllib.parse.urlencode({{k: v for k, v in query.items() if v is not None}}, doseq=True)\n        sent = {{\"accept\": \"application/json\", **self.headers}}\n        sent.update({{k: str(v) for k, v in headers.items() if v is not None}})\n        data = None\n        if body is not None:\n            data = json.dumps(body).encode()\n            sent[\"content-type\"] = \"application/json\"\n        url = self.base_url + path + (\"?\" + search if search else \"\")\n        request = urllib.request.Request(url, data=data, headers=sent, method=method)\n        try:\n            with urllib.request.urlopen(request, timeout=self.timeout) as response:\n                text = response.read().decode()\n        except urllib.error.HTTPError as error:\n            raise ApiError(error.code, error.read().decode(errors=\"replace\")) from error\n        return json.loads(text) if text else None\n",
        quoted(base)
    );
    for request in requests {
        let mut inputs = vec!["self".to_owned()];
        let mut later = Vec::new();
        for parameter in &request.parameters {
            let kind = type_of(&parameter.schema, true, 0);
            let name = snake(&parameter.label);
            if parameter.needed {
                inputs.push(format!("{name}: {kind}"));
            } else {
                later.push(format!("{name}: Optional[{kind}] = None"));
            }
        }
        if let Some((schema, needed)) = &request.body {
            let kind = type_of(schema, true, 0);
            if *needed {
                inputs.push(format!("body: {kind}"));
            } else {
                later.insert(0, format!("body: Optional[{kind}] = None"));
            }
        }
        inputs.extend(later);
        let pick = |place: &str| {
            let rows: Vec<String> = request
                .parameters
                .iter()
                .filter(|parameter| parameter.place == place)
                .map(|parameter| {
                    format!("{}: {}", quoted(&parameter.name), snake(&parameter.label))
                })
                .collect();
            format!("{{{}}}", rows.join(", "))
        };
        let names: Vec<String> = request
            .parameters
            .iter()
            .filter(|parameter| parameter.place == "path")
            .map(|parameter| {
                format!(
                    ".replace({}, urllib.parse.quote(str({}), safe=\"\"))",
                    quoted(&format!("{{{}}}", parameter.name)),
                    snake(&parameter.label)
                )
            })
            .collect();
        let answer = if request.answer.is_object() {
            type_of(&request.answer, true, 0)
        } else {
            "None".to_owned()
        };
        let _ = write!(
            text,
            "\n    def {}({}) -> {answer}:\n",
            snake(&request.name),
            inputs.join(", ")
        );
        if !request.about.is_empty() {
            let _ = writeln!(text, "        {}", quoted(&request.about));
        }
        let _ = writeln!(
            text,
            "        return self._send(\"{}\", {}{}, {}, {}{})",
            request.method,
            quoted(&request.path),
            names.concat(),
            pick("query"),
            pick("header"),
            if request.body.is_some() { ", body" } else { "" }
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{client, parts};

    #[test]
    fn names_are_split_into_words() {
        assert_eq!(
            parts("getHTTPServer_id-2"),
            ["get", "http", "server", "id", "2"]
        );
        assert_eq!(parts("get /pets/{petId}"), ["get", "pets", "pet", "id"]);
    }

    fn description() -> serde_json::Value {
        json!({"openapi":"3.0.1","servers":[{"url":"https://api.test/v1"}],
            "components":{"schemas":{"Pet":{"type":"object","required":["id"],"properties":{
                "id":{"type":"integer"},"tag":{"type":"string","nullable":true},"kind":{"enum":["cat","dog"]}}}}},
            "paths":{"/pets/{petId}":{"get":{"operationId":"getPet","summary":"Read a pet",
                "parameters":[{"name":"petId","in":"path","required":true,"schema":{"type":"string"}},
                    {"name":"class","in":"query","schema":{"type":"array","items":{"type":"string"}}}],
                "responses":{"200":{"content":{"application/json":{"schema":{"$ref":"#/components/schemas/Pet"}}}}}},
              "put":{"requestBody":{"required":true,"content":{"application/json":{"schema":{"$ref":"#/components/schemas/Pet"}}}},"responses":{"204":{}}}}}})
    }

    #[test]
    fn both_clients_name_types_and_requests() {
        let (typescript, count) = client(&description(), "typescript").unwrap();
        assert_eq!(count, 2);
        for wanted in [
            "export interface Pet {",
            "\"id\": number;",
            "\"tag\"?: string | null;",
            "\"kind\"?: \"cat\" | \"dog\";",
            "async getPet(petId: string, _class?: Array<string>): Promise<Pet>",
            "`/pets/${encodeURIComponent(String(petId))}`",
            "async putPetsPetId(body: Pet): Promise<void>",
        ] {
            assert!(typescript.contains(wanted), "{wanted}\n{typescript}");
        }
        let (python, _) = client(&description(), "python").unwrap();
        for wanted in [
            "def get_pet(self, pet_id: str, _class: Optional[List[str]] = None) -> \"Pet\":",
            ".replace(\"{petId}\", urllib.parse.quote(str(pet_id), safe=\"\"))",
            "\"kind\": Literal[\"cat\", \"dog\"],",
        ] {
            assert!(python.contains(wanted), "{wanted}\n{python}");
        }
    }

    #[test]
    fn other_documents_are_refused() {
        assert!(client(&json!({"swagger":"2.0","paths":{}}), "python").is_err());
        assert!(client(&json!([]), "python").is_err());
    }
}
