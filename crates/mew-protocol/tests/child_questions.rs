use mew_protocol::{ClientMessage, ServerMessage};

#[test]
fn legacy_question_messages_keep_their_top_level_and_answer_semantics() {
    let request: ServerMessage = mew_protocol::decode_json(
        r#"{"type":"ask_user_request","request_id":"q","call_id":"ask","questions":[]}"#,
    )
    .unwrap();
    assert!(matches!(
        request,
        ServerMessage::AskUserRequest { subagent: None, .. }
    ));
    let response: ClientMessage = mew_protocol::decode_json(
        r#"{"type":"ask_user_response","request_id":"q","answers":["answer"]}"#,
    )
    .unwrap();
    assert!(matches!(
        response,
        ClientMessage::AskUserResponse {
            cancelled: false,
            ..
        }
    ));
}
