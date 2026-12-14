//! Independent JSON contract check: omitted metadata is not model text.
pub fn projected_message(mut original: serde_json::Value) -> serde_json::Value {
    if let Some(message) = original.get_mut("value").and_then(|m| m.as_object_mut()) {
        message.retain(|key, _| {
            [
                "role",
                "original_role",
                "author_name",
                "recipient",
                "create_time",
                "update_time",
                "content_type",
                "content",
                "attachments",
            ]
            .contains(&key.as_str())
        });
        if let Some(blocks) = message
            .get_mut("content")
            .and_then(|v| v.get_mut("value"))
            .and_then(|v| v.as_array_mut())
        {
            for block in blocks {
                if block["kind"] == "text" || block["kind"] == "reference" {
                    block.as_object_mut().unwrap().remove("raw");
                }
            }
        }
    }
    original
}
