//! The history goes straight to the output buffer. The old `Value` round trip
//! ordered every object, even nested sources. Cargo feature unification gives
//! insertion order with `preserve_order` and sorted keys without it.

use std::sync::LazyLock;

use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use crate::types::{
    CacheControl, DocumentSource, ImageSource, InputContentBlock as Block, InputMessage,
    MessageRequest, SystemBlock, ToolDefinition, ToolResultContentBlock as ResultBlock,
};

static INSERTION_ORDER: LazyLock<bool> = LazyLock::new(|| {
    let mut map = Map::new();
    map.insert("z".into(), Value::Null);
    map.insert("a".into(), Value::Null);
    map.keys().next().is_some_and(|key| key == "z")
});

#[derive(Serialize)]
struct CountTokensRequest<'a> {
    model: &'a str,
    messages: &'a [InputMessage],
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<&'a [SystemBlock]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<&'a [ToolDefinition]>,
}

#[derive(Serialize)]
struct SortedCount<'a> {
    messages: Messages<'a>,
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<Sorted<&'a [SystemBlock]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Sorted<&'a [ToolDefinition]>>,
}

pub(super) fn count_tokens_body(request: &MessageRequest) -> serde_json::Result<Vec<u8>> {
    let model = crate::wire_model_id(&request.model);
    if *INSERTION_ORDER {
        return serde_json::to_vec(&CountTokensRequest {
            model: &model,
            messages: &request.messages,
            system: request.system.as_deref(),
            tools: request.tools.as_deref(),
        });
    }
    serde_json::to_vec(&SortedCount {
        messages: Messages::new(&request.messages),
        model: &model,
        system: request.system.as_deref().map(Sorted),
        tools: request.tools.as_deref().map(Sorted),
    })
}

/// The profile and gateway can still edit the small envelope, including the
/// position of the messages key (Vertex uses `Map::remove`).
pub(super) struct Body<'a> {
    pub fields: &'a Map<String, Value>,
    pub messages: Messages<'a>,
}

impl Serialize for Body<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len()))?;
        for (key, value) in self.fields {
            if key == "messages" {
                map.serialize_entry(key, &self.messages)?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

pub(super) struct Messages<'a> {
    pub history: &'a [InputMessage],
    pub marks: Vec<(usize, String)>,
    pub cache_last_user: bool,
}

impl<'a> Messages<'a> {
    pub fn new(history: &'a [InputMessage]) -> Self {
        Self { history, marks: Vec::new(), cache_last_user: false }
    }

    pub fn breakpoints(&self) -> usize {
        self.history.iter().flat_map(|message| &message.content)
            .filter(|block| cache_control(block).is_some()).count()
    }
}

impl Serialize for Messages<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let last_user = if self.cache_last_user {
            self.history.iter().rposition(|message| message.role == "user")
        } else {
            None
        };
        let mut seq = serializer.serialize_seq(Some(self.history.len() + self.marks.len()))?;
        let mut marks = self.marks.iter().peekable();
        for (index, message) in self.history.iter().enumerate() {
            let cache_tail = Some(index) == last_user;
            if *INSERTION_ORDER && !cache_tail {
                seq.serialize_element(message)?;
            } else {
                seq.serialize_element(&Message { message, cache_tail })?;
            }
            while let Some((_, effort)) = marks.next_if(|(at, _)| *at == index + 1) {
                seq.serialize_element(&super::effort_message(effort))?;
            }
        }
        seq.end()
    }
}

struct Message<'a> {
    message: &'a InputMessage,
    cache_tail: bool,
}

impl Serialize for Message<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        if *INSERTION_ORDER {
            map.serialize_entry("role", &self.message.role)?;
        }
        map.serialize_entry("content", &Content(&self.message.content, self.cache_tail))?;
        if !*INSERTION_ORDER {
            map.serialize_entry("role", &self.message.role)?;
        }
        map.end()
    }
}

struct Content<'a>(&'a [Block], bool);

impl Serialize for Content<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for (index, block) in self.0.iter().enumerate() {
            let add_cache = self.1 && index + 1 == self.0.len() && cache_control(block).is_none();
            if !*INSERTION_ORDER {
                seq.serialize_element(&SortedBlock(block, add_cache))?;
            } else if add_cache {
                #[derive(Serialize)]
                struct Cached<'a> {
                    #[serde(flatten)]
                    block: &'a Block,
                    cache_control: CacheControl,
                }
                seq.serialize_element(&Cached { block, cache_control: CacheControl::ephemeral_1h() })?;
            } else {
                seq.serialize_element(block)?;
            }
        }
        seq.end()
    }
}

fn cache_control(block: &Block) -> Option<&CacheControl> {
    match block {
        Block::Text { cache_control, .. } | Block::Image { cache_control, .. }
        | Block::Document { cache_control, .. } | Block::ToolUse { cache_control, .. }
        | Block::ToolResult { cache_control, .. } => cache_control.as_ref(),
        Block::Thinking { .. } | Block::RedactedThinking { .. } => None,
    }
}

struct SortedBlock<'a>(&'a Block, bool);

impl Serialize for SortedBlock<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(cache) = cache_control(self.0) {
            map.serialize_entry("cache_control", &Sorted(cache))?;
        } else if self.1 {
            map.serialize_entry("cache_control", &Sorted(&CacheControl::ephemeral_1h()))?;
        }
        let kind = match self.0 {
            Block::Text { text, .. } => {
                map.serialize_entry("text", text)?;
                "text"
            }
            Block::Image { source, .. } => {
                map.serialize_entry("source", &Source::from(source))?;
                "image"
            }
            Block::Document { source: DocumentSource::Base64 { media_type, data }, .. } => {
                map.serialize_entry("source", &Source { data, media_type, kind: "base64" })?;
                "document"
            }
            Block::ToolUse { id, input, name, .. } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("input", input)?;
                map.serialize_entry("name", name)?;
                "tool_use"
            }
            Block::ToolResult { content, is_error, tool_use_id, .. } => {
                map.serialize_entry("content", &Sorted(content.as_slice()))?;
                if *is_error {
                    map.serialize_entry("is_error", is_error)?;
                }
                map.serialize_entry("tool_use_id", tool_use_id)?;
                "tool_result"
            }
            Block::Thinking { signature, thinking } => {
                map.serialize_entry("signature", signature)?;
                map.serialize_entry("thinking", thinking)?;
                "thinking"
            }
            Block::RedactedThinking { data } => {
                map.serialize_entry("data", data)?;
                "redacted_thinking"
            }
        };
        map.serialize_entry("type", kind)?;
        map.end()
    }
}

#[derive(Serialize)]
struct Source<'a> {
    data: &'a str,
    media_type: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
}

impl<'a> From<&'a ImageSource> for Source<'a> {
    fn from(source: &'a ImageSource) -> Self {
        Self { data: &source.data, media_type: &source.media_type, kind: &source.kind }
    }
}

struct Sorted<T>(T);

impl<T> Serialize for Sorted<&[T]> where for<'a> Sorted<&'a T>: Serialize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(Sorted))
    }
}

impl Serialize for Sorted<&ResultBlock> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self.0 {
            ResultBlock::Text { text } => {
                map.serialize_entry("text", text)?;
                map.serialize_entry("type", "text")?;
            }
            ResultBlock::Json { value } => {
                map.serialize_entry("type", "json")?;
                map.serialize_entry("value", value)?;
            }
            ResultBlock::Image { source } => {
                map.serialize_entry("source", &Source::from(source))?;
                map.serialize_entry("type", "image")?;
            }
        }
        map.end()
    }
}

impl Serialize for Sorted<&CacheControl> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(ttl) = &self.0.ttl {
            map.serialize_entry("ttl", ttl)?;
        }
        map.serialize_entry("type", &self.0.control_type)?;
        map.end()
    }
}

impl Serialize for Sorted<&SystemBlock> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let SystemBlock::Text { text, cache_control } = self.0;
        let mut map = serializer.serialize_map(None)?;
        if let Some(cache) = cache_control {
            map.serialize_entry("cache_control", &Sorted(cache))?;
        }
        map.serialize_entry("text", text)?;
        map.serialize_entry("type", "text")?;
        map.end()
    }
}

impl Serialize for Sorted<&ToolDefinition> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(description) = &self.0.description {
            map.serialize_entry("description", description)?;
        }
        map.serialize_entry("input_schema", &self.0.input_schema)?;
        map.serialize_entry("name", &self.0.name)?;
        map.end()
    }
}
