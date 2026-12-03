use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::{Value, value::RawValue};

use crate::{JsonText, ModelRef, ProviderKind, ToolCallId};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<ContentBlock>,
    pub origin: Option<ModelRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text(TextBlock),
    Reasoning(ReasoningBlock),
    ToolUse(ToolUseBlock),
    ToolResult(ToolResultBlock),
    Image(ImageBlock),
}

const CONTENT_BLOCK_VARIANTS: &[&str] = &["text", "reasoning", "tool_use", "tool_result", "image"];

impl<'de> Deserialize<'de> for ContentBlock {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| D::Error::missing_field("type"))?
            .to_owned();
        let block = match kind.as_str() {
            "text" => serde_json::from_value(value).map(Self::Text),
            "reasoning" => serde_json::from_value(value).map(Self::Reasoning),
            "tool_use" => serde_json::from_value(value).map(Self::ToolUse),
            "tool_result" => serde_json::from_value(value).map(Self::ToolResult),
            "image" => serde_json::from_value(value).map(Self::Image),
            other => return Err(D::Error::unknown_variant(other, CONTENT_BLOCK_VARIANTS)),
        };
        block.map_err(D::Error::custom)
    }
}

fn raw_from_any<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<RawValue>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    serde_json::value::to_raw_value(&value).map_err(D::Error::custom)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextBlock {
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReasoningBlock {
    pub provider: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(deserialize_with = "raw_from_any")]
    pub raw: Box<RawValue>,
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolUseBlock {
    pub call_id: ToolCallId,
    pub name: String,
    pub arguments: JsonText,
    pub provider_item_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResultBlock {
    pub call_id: ToolCallId,
    pub content: Vec<ToolResultPart>,
    pub is_error: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageBlock {
    pub media_type: String,
    pub data: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolResultPart {
    Text { text: String },
    Image(ImageBlock),
    Media(ImageBlock),
}

#[cfg(test)]
mod tests {
    use serde::{
        Deserialize, Deserializer,
        de::{
            IntoDeserializer, Visitor,
            value::{Error, MapDeserializer, SeqDeserializer},
        },
        forward_to_deserialize_any,
    };
    use serde_json::{Value, json};

    use super::{ContentBlock, ImageBlock, ToolResultPart};

    #[test]
    fn an_image_part_round_trips_through_the_store_shape() {
        let part = ToolResultPart::Image(ImageBlock {
            media_type: "image/png".to_owned(),
            data: "iVBORw0KGgo=".to_owned(),
        });
        let text = serde_json::to_string(&part).unwrap();
        assert_eq!(
            text,
            r#"{"type":"image","media_type":"image/png","data":"iVBORw0KGgo="}"#
        );
        assert_eq!(serde_json::from_str::<ToolResultPart>(&text).unwrap(), part);
    }

    struct Structural(Value);

    impl IntoDeserializer<'_, Error> for Structural {
        type Deserializer = Self;

        fn into_deserializer(self) -> Self {
            self
        }
    }

    impl<'de> Deserializer<'de> for Structural {
        type Error = Error;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0 {
                Value::Null => visitor.visit_unit(),
                Value::Bool(flag) => visitor.visit_bool(flag),
                Value::Number(number) => match (number.as_u64(), number.as_i64()) {
                    (Some(unsigned), _) => visitor.visit_u64(unsigned),
                    (None, Some(signed)) => visitor.visit_i64(signed),
                    (None, None) => visitor.visit_f64(number.as_f64().unwrap_or_default()),
                },
                Value::String(text) => visitor.visit_string(text),
                Value::Array(items) => {
                    visitor.visit_seq(SeqDeserializer::new(items.into_iter().map(Structural)))
                }
                Value::Object(fields) => visitor.visit_map(MapDeserializer::new(
                    fields
                        .into_iter()
                        .map(|(key, value)| (key, Structural(value))),
                )),
            }
        }

        fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            if self.0.is_null() {
                visitor.visit_none()
            } else {
                visitor.visit_some(self)
            }
        }

        forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
            byte_buf unit unit_struct newtype_struct seq tuple tuple_struct map struct
            enum identifier ignored_any
        }
    }

    fn every_block() -> Vec<Value> {
        vec![
            json!({ "type": "text", "text": "hello" }),
            json!({
                "type": "reasoning",
                "provider": "anthropic",
                "raw": { "type": "thinking", "thinking": "hm", "signature": "abc" },
                "summary": "hm"
            }),
            json!({
                "type": "tool_use",
                "call_id": "call-1",
                "name": "read_file",
                "arguments": "{\"path\":\"a.txt\"}",
                "provider_item_id": null
            }),
            json!({
                "type": "tool_result",
                "call_id": "call-1",
                "content": [
                    { "type": "text", "text": "one" },
                    { "type": "image", "media_type": "image/png", "data": "iVBORw0KGgo=" }
                ],
                "is_error": false
            }),
            json!({ "type": "image", "media_type": "image/png", "data": "iVBORw0KGgo=" }),
        ]
    }

    #[test]
    fn every_block_reads_through_a_deserializer_that_is_not_a_json_text_reader() {
        for value in every_block() {
            let block = ContentBlock::deserialize(Structural(value.clone()))
                .unwrap_or_else(|error| panic!("{value}: {error}"));
            assert_eq!(serde_json::to_value(&block).unwrap(), value);
        }
    }

    #[test]
    fn every_block_still_reads_from_json_text() {
        for value in every_block() {
            let block = serde_json::from_str::<ContentBlock>(&value.to_string()).unwrap();
            assert_eq!(serde_json::to_value(&block).unwrap(), value);
        }
    }

    #[test]
    fn an_unknown_or_missing_type_is_refused() {
        let unknown = ContentBlock::deserialize(Structural(json!({ "type": "video" })));
        assert!(
            unknown
                .unwrap_err()
                .to_string()
                .contains("unknown variant `video`")
        );
        let missing = ContentBlock::deserialize(Structural(json!({ "text": "x" })));
        assert!(
            missing
                .unwrap_err()
                .to_string()
                .contains("missing field `type`")
        );
    }
}
