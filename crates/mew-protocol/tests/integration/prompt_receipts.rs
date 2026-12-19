use mew_protocol::{decode_json, encode_json, ServerMessage};

#[test]
fn user_echo_request_identity_is_optional_and_round_trips() {
    let legacy = decode_json::<ServerMessage>(r#"{"type":"user_message","text":"hello"}"#).unwrap();
    assert!(matches!(
        legacy,
        ServerMessage::UserMessage {
            request_id: None,
            ..
        }
    ));
    let value = serde_json::to_value(legacy).unwrap();
    assert!(value.get("request_id").is_none());
    let echo = ServerMessage::UserMessage {
        text: "hello".into(),
        request_id: Some("request".into()),
        steered: false,
    };
    assert!(
        matches!(decode_json::<ServerMessage>(&encode_json(&echo).unwrap()).unwrap(),
        ServerMessage::UserMessage {request_id:Some(request),..} if request=="request")
    );
}
