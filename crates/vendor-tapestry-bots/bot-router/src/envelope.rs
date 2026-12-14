//! The reduced-request envelope (IR-15) and the one internal shape of a tool request.
//!
//! In reduced mode the model's reply holds at most one block between two marker lines. The
//! host waits for the whole reply, validates the framing, then every item in order, before
//! anything runs. Native providers' tool calls map to the same [`ToolRequest`] shape.

use std::collections::BTreeSet;

use bot_core::ports::StreamEvent;
use bot_proto::delivery::{Delivery, DeliveryInput, DeliveryKind};
use bot_proto::ids::ToolCallId;
use serde_json::{Map, Value};

use crate::tools::Authorized;

/// The line that starts a block. Fixed per release.
pub const BLOCK_START: &str = "<<<tool-block>>>";
/// The line that ends a block. Fixed per release.
pub const BLOCK_END: &str = "<<<end-tool-block>>>";
/// The largest block body, in bytes (IR-15 limits: 64 KiB, tunable).
pub const MAX_BLOCK_BYTES: usize = 64 * 1024;
/// The most items in a block (IR-15 limits: 16, tunable).
pub const MAX_ITEMS: usize = 16;

/// A tool request: the one internal shape for native and reduced providers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRequest {
    /// The call id, unique within its block or attempt.
    pub call: ToolCallId,
    /// The tool name.
    pub name: String,
    /// The arguments object.
    pub arguments: Map<String, Value>,
}

impl ToolRequest {
    /// The request of a native provider's complete tool call, or `None` for any other event
    /// or a call whose input is not an object.
    #[must_use]
    pub fn from_stream(event: &StreamEvent) -> Option<Self> {
        let StreamEvent::ToolCall { call, name, input } = event else {
            return None;
        };
        Some(Self {
            call: call.clone(),
            name: name.clone(),
            arguments: input.as_object()?.clone(),
        })
    }
}

/// One validated item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A tool request.
    Tool(ToolRequest),
    /// A delivery (spec 01 TR-4).
    Delivery(Delivery),
}

/// A validated block: its items run in order; results are correlated by block id and call id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The block id.
    pub id: String,
    /// The items, in order.
    pub items: Vec<Item>,
}

/// A reduced reply: ordinary text outside the block, and the block if there was one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The text outside the block, lines joined with `\n`.
    pub text: String,
    /// The block.
    pub block: Option<Block>,
}

/// Why a whole reply runs nothing: the model is told the reply was malformed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Malformed {
    /// More than one block.
    #[error("the reply holds more than one block")]
    TwoBlocks,
    /// A start marker without its end marker.
    #[error("the block is not terminated")]
    Unterminated,
    /// A marker inside a block body, or an end marker outside a block.
    #[error("a marker appears inside a block body or outside a block")]
    StrayMarker,
    /// The body exceeds the block bound.
    #[error("the block is {0} bytes, over the bound of {MAX_BLOCK_BYTES}")]
    Oversize(usize),
    /// The body is not one JSON object with a block id and an item list.
    #[error("the block cannot be parsed: {0}")]
    Unparseable(String),
    /// Too many items.
    #[error("the block has {0} items, over the bound of {MAX_ITEMS}")]
    TooManyItems(usize),
    /// One item failed: nothing from the block runs.
    #[error("item {index} failed: {fault}")]
    Item {
        /// The item's position, from 0.
        index: usize,
        /// The item's call id, when it had one.
        call: Option<String>,
        /// What failed.
        fault: ItemFault,
    },
}

/// What failed in one item; every variant names the failing field or id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ItemFault {
    /// A field is missing or has the wrong shape.
    #[error("field `{0}` is missing or malformed")]
    Field(&'static str),
    /// The tool is outside the authorized set of the execution mode (IR-7).
    #[error("tool `{0}` is not authorized in this mode")]
    Unauthorized(String),
    /// The call id repeats an earlier item's.
    #[error("call id `{0}` is repeated")]
    RepeatedCall(String),
    /// A TR-4 field rule failed.
    #[error("delivery field `{0}` is invalid")]
    DeliveryField(&'static str),
    /// The mode has no such delivery type (a delivery from a child, a widget in a room).
    #[error("delivery type `{0}` is not available in this mode")]
    DeliveryNotInMode(DeliveryKind),
}

fn split(reply: &str) -> Result<(String, Option<String>), Malformed> {
    let mut text = Vec::new();
    let mut body: Option<Vec<&str>> = None;
    let mut done: Option<String> = None;
    for line in reply.lines() {
        match (line, body.as_mut()) {
            (BLOCK_START, Some(_)) | (BLOCK_END, None) => return Err(Malformed::StrayMarker),
            (BLOCK_START, None) if done.is_some() => return Err(Malformed::TwoBlocks),
            (BLOCK_START, None) => body = Some(Vec::new()),
            (BLOCK_END, Some(lines)) => {
                done = Some(lines.join("\n"));
                body = None;
            }
            (_, Some(lines)) => lines.push(line),
            (_, None) => text.push(line),
        }
    }
    if body.is_some() {
        return Err(Malformed::Unterminated);
    }
    Ok((text.join("\n"), done))
}

fn str_field<'v>(obj: &'v Map<String, Value>, name: &'static str) -> Result<&'v str, ItemFault> {
    obj.get(name)
        .and_then(Value::as_str)
        .ok_or(ItemFault::Field(name))
}

fn item(
    value: &Value,
    allowed: &Authorized,
    seen: &mut BTreeSet<String>,
) -> Result<Item, (Option<String>, ItemFault)> {
    let obj = value.as_object().ok_or((None, ItemFault::Field("item")))?;
    let kind = str_field(obj, "kind").map_err(|f| (None, f))?;
    match kind {
        "tool" => {
            let call = str_field(obj, "call_id").map_err(|f| (None, f))?;
            let named = |f| (Some(call.to_owned()), f);
            let id = ToolCallId::new(call).map_err(|_| named(ItemFault::Field("call_id")))?;
            if !seen.insert(call.to_owned()) {
                return Err(named(ItemFault::RepeatedCall(call.to_owned())));
            }
            let name = str_field(obj, "name").map_err(named)?;
            if !allowed.has_tool(name) {
                return Err(named(ItemFault::Unauthorized(name.to_owned())));
            }
            let arguments = obj
                .get("arguments")
                .and_then(Value::as_object)
                .ok_or_else(|| named(ItemFault::Field("arguments")))?
                .clone();
            Ok(Item::Tool(ToolRequest {
                call: id,
                name: name.to_owned(),
                arguments,
            }))
        }
        "delivery" => {
            let raw = obj
                .get("delivery")
                .ok_or((None, ItemFault::Field("delivery")))?;
            let input: DeliveryInput = serde_json::from_value(raw.clone())
                .map_err(|_| (None, ItemFault::Field("delivery")))?;
            if !allowed.deliveries.contains(&input.kind) {
                return Err((None, ItemFault::DeliveryNotInMode(input.kind)));
            }
            let delivery = input
                .validate()
                .map_err(|e| (None, ItemFault::DeliveryField(e.field())))?;
            Ok(Item::Delivery(delivery))
        }
        _ => Err((None, ItemFault::Field("kind"))),
    }
}

fn block(body: &str, allowed: &Authorized) -> Result<Block, Malformed> {
    if body.len() > MAX_BLOCK_BYTES {
        return Err(Malformed::Oversize(body.len()));
    }
    let value: Value =
        serde_json::from_str(body).map_err(|e| Malformed::Unparseable(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| Malformed::Unparseable("not an object".to_owned()))?;
    let id = obj
        .get("block_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Malformed::Unparseable("no block_id".to_owned()))?;
    let raw_items = obj
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| Malformed::Unparseable("no items".to_owned()))?;
    if raw_items.len() > MAX_ITEMS {
        return Err(Malformed::TooManyItems(raw_items.len()));
    }
    let mut seen = BTreeSet::new();
    let mut items = Vec::with_capacity(raw_items.len());
    for (index, raw) in raw_items.iter().enumerate() {
        let it = item(raw, allowed, &mut seen).map_err(|(call, fault)| Malformed::Item {
            index,
            call,
            fault,
        })?;
        items.push(it);
    }
    Ok(Block {
        id: id.to_owned(),
        items,
    })
}

/// Parses and validates a whole reduced reply (IR-15). Nothing may run unless this returns
/// `Ok`; on `Ok` the block's items run in order.
///
/// # Errors
///
/// [`Malformed`] for any framing, parse, bound or item failure; one failure runs nothing from
/// the reply.
pub fn parse_reply(reply: &str, allowed: &Authorized) -> Result<Reply, Malformed> {
    let (text, body) = split(reply)?;
    let block = body.map(|b| block(&b, allowed)).transpose()?;
    Ok(Reply { text, block })
}
