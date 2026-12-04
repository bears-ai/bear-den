use std::{
    future::{ready, Future},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

use crate::LlmSendAuthorizer;

use super::*;

const STYLES: [LlmApiStyle; 2] = [
    LlmApiStyle::ChatCompletionsStream,
    LlmApiStyle::ResponsesStream,
];

struct Authorizer {
    calls: AtomicUsize,
    allowed_calls: usize,
    revoked: AtomicBool,
}

impl Authorizer {
    fn new(allowed_calls: usize) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            allowed_calls,
            revoked: AtomicBool::new(false),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl std::fmt::Debug for Authorizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PERSONAL_CANARY HEADER_SECRET_CANARY")
    }
}

impl LlmSendAuthorizer for Authorizer {
    fn authorize(&self) -> Pin<Box<dyn Future<Output = Result<(), DenError>> + Send + '_>> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            // Exercise a genuinely asynchronous authorizer, not just a ready result.
            tokio::task::yield_now().await;
            if call <= self.allowed_calls && !self.revoked.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(DenError::System(canary_body("revoked")))
            }
        })
    }
}

fn authorized_request(authorizer: &Arc<Authorizer>) -> ChatCompletionRequest {
    let mut request = request();
    request.send_policy = LlmSendPolicy::Authorized(authorizer.clone());
    request
}

fn assert_denied(error: DenError) {
    assert_safe(&format!("{error} {error:?}"));
    let DenError::Authorization(message) = error else {
        panic!("authorization failure must not become a provider/transport failure")
    };
    assert_eq!(message, "LLM send authorization denied");
}

fn path(style: LlmApiStyle) -> &'static str {
    match style {
        LlmApiStyle::ChatCompletionsStream => "chat/completions",
        LlmApiStyle::ResponsesStream => "responses",
    }
}

fn body(request: &ChatCompletionRequest, style: LlmApiStyle) -> Value {
    match style {
        LlmApiStyle::ChatCompletionsStream => request.to_body(),
        LlmApiStyle::ResponsesStream => request.to_responses_body(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_endpoints_initial_denial_sends_nothing_and_contains_guard_errors() {
    for style in STYLES {
        let server = Server::start(vec![]);
        let client = client(&server.url);
        let authorizer = Authorizer::new(0);
        let request = authorized_request(&authorizer);
        let capture = Capture::default();
        let _guard = tracing::subscriber::set_default(capture.clone());
        assert_denied(call(&client, style, &request).await.unwrap_err());
        assert_eq!(authorizer.calls(), 1);
        assert!(server.finish().is_empty());
        assert_safe(&capture.output());
        assert!(!capture.output().contains("retrying LLM provider request"));
        assert!(!capture.output().contains("LLM provider request failed"));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_byte_stream_apis_apply_initial_authorization() {
    for style in STYLES {
        let server = Server::start(vec![]);
        let client = client(&server.url);
        let authorizer = Authorizer::new(0);
        let request = authorized_request(&authorizer);
        let error = match style {
            LlmApiStyle::ChatCompletionsStream => client
                .chat_completions_byte_stream(&request)
                .await
                .err()
                .unwrap(),
            LlmApiStyle::ResponsesStream => {
                client.responses_byte_stream(&request).await.err().unwrap()
            }
        };
        assert_denied(error);
        assert_eq!(authorizer.calls(), 1);
        assert!(server.finish().is_empty());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_endpoints_revocation_during_real_backoff_prevents_second_send() {
    for style in STYLES {
        let server = Server::start(vec![Reply::http(503, canary_body("overloaded"))]);
        let client = client(&server.url);
        let authorizer = Authorizer::new(usize::MAX);
        let request = authorized_request(&authorizer);
        let capture = Capture::default();
        let _guard = tracing::subscriber::set_default(capture.clone());
        let (result, ()) = tokio::join!(
            async {
                tokio::time::timeout(Duration::from_secs(5), call(&client, style, &request))
                    .await
                    .expect("revocation must not consume the provider retry budget")
            },
            async {
                tokio::time::timeout(Duration::from_secs(1), async {
                    while !capture.output().contains("retrying LLM provider request") {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("first failure must enter backoff");
                authorizer.revoked.store(true, Ordering::SeqCst);
            },
        );
        assert_denied(result.unwrap_err());
        assert_eq!(authorizer.calls(), 2);
        assert_eq!(server.finish().len(), 1);
        assert_safe(&capture.output());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_endpoints_denied_key_selection_fallback_never_sends_again() {
    for style in STYLES {
        let server = Server::start(vec![Reply::http(
            400,
            canary_body("no keys found that support model"),
        )]);
        let client = client(&server.url);
        let authorizer = Authorizer::new(1);
        let capture = Capture::default();
        let _guard = tracing::subscriber::set_default(capture.clone());
        assert_denied(
            call(&client, style, &authorized_request(&authorizer))
                .await
                .unwrap_err(),
        );
        assert_eq!(authorizer.calls(), 2);
        assert_eq!(server.finish().len(), 1);
        assert_safe(&capture.output());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_endpoints_authorize_all_four_retry_sends_with_unchanged_pauses() {
    for style in STYLES {
        // Cover retry exhaustion as well as a successful fourth send.
        for (disconnect, final_success) in [(false, false), (true, false), (false, true)] {
            let server = Server::start(
                (0..4)
                    .map(|index| {
                        if final_success && index == 3 {
                            Reply::http(200, "fourth send success")
                        } else if disconnect {
                            Reply::Disconnect
                        } else {
                            Reply::http(503, canary_body("overloaded"))
                        }
                    })
                    .collect(),
            );
            let client = client(&server.url);
            let authorizer = Authorizer::new(usize::MAX);
            let request = authorized_request(&authorizer);
            let body = body(&request, style);
            let url = format!("{}/{}", server.url, path(style));
            let mut pauses = Vec::new();
            let capture = Capture::default();
            let _guard = tracing::subscriber::set_default(capture.clone());
            let result = send_llm_provider_request_with_policy_and_retry_delay(
                || {
                    client
                        .http_for_policy(&request.send_policy)
                        .post(&url)
                        .json(&body)
                },
                style,
                Instant::now(),
                &request.send_policy,
                |delay| {
                    pauses.push((authorizer.calls(), delay));
                    ready(())
                },
            )
            .await;
            if final_success {
                let (response, attempts) = result.unwrap();
                assert_eq!(attempts, 4);
                assert_eq!(response.text().await.unwrap(), "fourth send success");
            } else {
                let failure = expect_provider(result.unwrap_err());
                assert!(failure.retry_exhausted());
                assert_eq!(failure.retry_attempts(), 4);
            }
            assert_eq!(authorizer.calls(), 4);
            assert_eq!(
                pauses,
                [
                    (1, Duration::from_secs(2)),
                    (2, Duration::from_secs(4)),
                    (3, Duration::from_secs(54)),
                ]
            );
            let requests = server.finish();
            assert_eq!(requests.len(), authorizer.calls());
            for request in requests {
                assert!(request.starts_with(&format!("POST /v1/{} HTTP/1.1", path(style))));
            }
            assert_safe(&capture.output());
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_endpoints_authorized_success_preserves_standard_wire_body_and_headers() {
    for style in STYLES {
        let server = Server::start(vec![
            Reply::http(200, "successful PERSONAL_CANARY response"),
            Reply::http(200, "successful PERSONAL_CANARY response"),
        ]);
        let client = client(&server.url);
        let authorizer = Authorizer::new(usize::MAX);
        let standard = request();
        let authorized = authorized_request(&authorizer);
        for request in [&standard, &authorized] {
            let response = call(&client, style, request).await.unwrap();
            assert_eq!(
                response.text().await.unwrap(),
                "successful PERSONAL_CANARY response"
            );
        }
        assert_eq!(authorizer.calls(), 1);
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        let expected = body(&standard, style);
        for request in &requests {
            let (headers, body) = request.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with(&format!("POST /v1/{} HTTP/1.1", path(style))));
            assert_eq!(serde_json::from_str::<Value>(body).unwrap(), expected);
            assert!(!body.contains("send_policy"));
            assert!(!body.contains("Authorized"));
            assert_eq!(header(request, "x-bf-vk"), Some("HEADER_SECRET_CANARY"));
            assert_eq!(
                header(request, "x-bf-session-id"),
                Some("conversation-fixture")
            );
            assert_eq!(
                header(request, "x-bf-cache-key"),
                Some("conversation-fixture")
            );
            assert_eq!(header(request, "x-bf-cache-type"), Some("direct"));
        }
        let headers = |request: &str| {
            request
                .split_once("\r\n\r\n")
                .unwrap()
                .0
                .lines()
                .map(str::to_string)
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(headers(&requests[0]), headers(&requests[1]));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_endpoints_authorized_fallback_counts_sends_and_preserves_wire_contract() {
    for style in STYLES {
        let server = Server::start(vec![
            Reply::http(400, canary_body("no keys found that support model")),
            Reply::http(200, "fallback PERSONAL_CANARY success"),
        ]);
        let client = client(&server.url);
        let authorizer = Authorizer::new(usize::MAX);
        let response = call(&client, style, &authorized_request(&authorizer))
            .await
            .unwrap();
        assert_eq!(
            response.text().await.unwrap(),
            "fallback PERSONAL_CANARY success"
        );
        let requests = server.finish();
        assert_eq!(authorizer.calls(), 2);
        assert_eq!(requests.len(), authorizer.calls());
        assert_eq!(
            requests[0].split_once("\r\n\r\n").unwrap().1,
            requests[1].split_once("\r\n\r\n").unwrap().1
        );
        for name in [
            "x-bf-vk",
            "x-bears-request-id",
            "x-bears-conversation-id",
            "x-bears-operation",
        ] {
            assert!(header(&requests[0], name).is_some());
            assert_eq!(header(&requests[0], name), header(&requests[1], name));
        }
        for name in ["x-bf-session-id", "x-bf-cache-key", "x-bf-cache-type"] {
            assert!(header(&requests[0], name).is_some());
            assert!(header(&requests[1], name).is_none());
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn both_endpoints_disable_redirects_only_for_authorized_requests() {
    for style in STYLES {
        for authorized in [false, true] {
            let target = Server::start(if authorized {
                vec![]
            } else {
                vec![Reply::http(200, "redirect success")]
            });
            let server = Server::start(vec![Reply::Redirect {
                status: 307,
                location: target.url.clone(),
            }]);
            let client = client(&server.url);
            let authorizer = Authorizer::new(usize::MAX);
            let request = if authorized {
                authorized_request(&authorizer)
            } else {
                request()
            };
            let result = call(&client, style, &request).await;
            if authorized {
                let failure = expect_provider(result.unwrap_err());
                assert_eq!(failure.http_status().unwrap().as_u16(), 307);
                assert_eq!(authorizer.calls(), 1);
                assert!(target.finish().is_empty());
            } else {
                assert_eq!(result.unwrap().text().await.unwrap(), "redirect success");
                assert_eq!(authorizer.calls(), 0);
                assert_eq!(target.finish().len(), 1);
            }
            assert_eq!(server.finish().len(), 1);
        }
    }
}

#[test]
fn policy_is_default_standard_cloneable_and_debug_redacts_guard_and_request_content() {
    assert!(matches!(LlmSendPolicy::default(), LlmSendPolicy::Standard));
    let authorizer = Authorizer::new(usize::MAX);
    let mut standard = request();
    standard.messages[0].tool_calls = Some(vec![ChatToolCall {
        id: "call".into(),
        call_type: "function".into(),
        function: ChatToolCallFunction {
            name: "tool".into(),
            arguments: "TOOL_ARGUMENT_CANARY".into(),
        },
    }]);
    standard.tools.push(LlmToolDefinition {
        name: "tool".into(),
        description: Some("TOOL_DESCRIPTION_CANARY".into()),
        parameters: json!({"default": "TOOL_SCHEMA_CANARY"}),
    });
    standard.tool_choice = Some(json!({"choice": "TOOL_CHOICE_CANARY"}));
    let normal_debug = format!("{standard:?}");
    assert!(normal_debug.contains("PERSONAL_CANARY"));
    assert!(normal_debug.contains("TOOL_ARGUMENT_CANARY"));
    let mut authorized = standard.clone();
    authorized.send_policy = LlmSendPolicy::Authorized(authorizer.clone());
    let clone = authorized.clone();
    let LlmSendPolicy::Authorized(cloned_guard) = &clone.send_policy else {
        panic!("clone lost authorizer")
    };
    let original_guard: Arc<dyn LlmSendAuthorizer> = authorizer;
    assert!(Arc::ptr_eq(cloned_guard, &original_guard));
    for debug in [
        format!("{authorized:?}"),
        format!("{authorized:#?}"),
        format!("{:?}", authorized.send_policy),
    ] {
        assert_safe(&debug);
        for canary in [
            "TOOL_ARGUMENT_CANARY",
            "TOOL_DESCRIPTION_CANARY",
            "TOOL_SCHEMA_CANARY",
            "TOOL_CHOICE_CANARY",
        ] {
            assert!(!debug.contains(canary));
        }
        assert!(debug.contains("REDACTED"));
    }
    for style in STYLES {
        assert_eq!(body(&standard, style), body(&authorized, style));
        let serialized = serde_json::to_string(&body(&authorized, style)).unwrap();
        assert!(!serialized.contains("send_policy"));
        assert!(!serialized.contains("Authorized"));
        assert!(serialized.contains("TOOL_ARGUMENT_CANARY"));
    }
}
