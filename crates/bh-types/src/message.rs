use std::borrow::Cow;

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::value::RawValue;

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

#[derive(Deserialize)]
struct BlockTag<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
}

impl<'de> Deserialize<'de> for ContentBlock {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        let json = raw.get();
        let tag: BlockTag<'_> = serde_json::from_str(json).map_err(D::Error::custom)?;
        let block = match tag.kind.as_ref() {
            "text" => serde_json::from_str(json).map(Self::Text),
            "reasoning" => serde_json::from_str(json).map(Self::Reasoning),
            "tool_use" => serde_json::from_str(json).map(Self::ToolUse),
            "tool_result" => serde_json::from_str(json).map(Self::ToolResult),
            "image" => serde_json::from_str(json).map(Self::Image),
            other => return Err(D::Error::unknown_variant(other, CONTENT_BLOCK_VARIANTS)),
        };
        block.map_err(D::Error::custom)
    }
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
}

#[cfg(test)]
mod tests {
    use super::{ImageBlock, ToolResultPart};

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
}
