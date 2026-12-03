mod snapshot;

use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        auth::{
            AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession,
        },
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde::Deserialize;

const RESOURCE: &str = "http://127.0.0.1:47130";
const AUTHORIZATION: &str = "http://127.0.0.1:47131";
const LOOPBACK: &str = "http://127.0.0.1:47132/callback";
const BROWSER_ORIGIN: &str = "https://patterm-spike.invalid/oauth/mcp/callback";
const CIMD: &str = "https://127.0.0.1:47133/client-metadata.json";

type Error = Box<dyn std::error::Error>;

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Evidence {
    registrations: u32,
    rejected: u32,
    document: u32,
    authorise: u32,
    exchange: u32,
    refresh: u32,
    init: u32,
    list: u32,
    calls: u32,
    unauthenticated: u32,
    #[serde(rename = "rejectedToken")]
    rejected_token: u32,
}

async fn start(
    manager: AuthorizationManager,
    request: AuthorizationRequest,
) -> Result<AuthorizationSession, Error> {
    AuthorizationSession::new(manager, request)
        .await
        .map_err(|(_, e)| e.into())
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    match std::env::args().nth(1).as_deref() {
        Some("snapshot") => return snapshot::inspect().map_err(Into::into),
        Some("mock") => {}
        _ => return Err("usage: m0-3-mcp-client mock|snapshot".into()),
    }
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    for profile in ["dcr", "cimd", "fallback", "fallback-no-dcr"] {
        let dcr = profile == "dcr";
        let dcr_rejected = profile == "fallback";
        let dcr_unavailable = profile == "fallback-no-dcr";
        let fallback = dcr_rejected || dcr_unavailable;
        let resource = format!("{RESOURCE}/mcp/{profile}");
        let challenge_response = http.post(&resource).json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "spike", "version": "1"}}
        })).send().await?;
        assert_eq!(challenge_response.status(), 401);
        let challenge = challenge_response.headers()["www-authenticate"]
            .to_str()?
            .to_owned();
        drop(challenge_response);

        let mut manager = AuthorizationManager::new(resource.as_str()).await?;
        let discovered = manager
            .resolve_metadata_from_challenge(Some(&challenge))
            .await?;
        assert!(discovered.source.is_discovered());
        let advertises_cimd = discovered
            .metadata
            .additional_fields
            .get("client_id_metadata_document_supported")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        assert_eq!(advertises_cimd, !dcr);
        manager.set_metadata(discovered.metadata);
        let loopback = || {
            AuthorizationRequest::new(LOOPBACK)
                .with_application_type("native")
                .with_client_name("Spike")
                .with_initial_scope_selection()
        };

        let session = if fallback {
            // Patterm withholds CIMD on an unlisted redirect. The mock rejects
            // that DCR, so the application retries with an eligible callback.
            let web = AuthorizationRequest::new(BROWSER_ORIGIN)
                .with_application_type("web")
                .with_client_name("Spike")
                .with_initial_scope_selection();
            match AuthorizationSession::new(manager, web).await {
                Err((manager, AuthError::RegistrationFailed(message)))
                    if advertises_cimd
                        && (message.contains("invalid_redirect_uri")
                            || message.contains("Dynamic client registration not supported")) =>
                {
                    start(manager, loopback().with_client_metadata_url(CIMD)).await?
                }
                Err((_, error)) => return Err(error.into()),
                Ok(_) => return Err("mock unexpectedly registered browser callback".into()),
            }
        } else if dcr {
            start(manager, loopback()).await?
        } else {
            start(manager, loopback().with_client_metadata_url(CIMD)).await?
        };

        // Navigate like a browser, but verify locations before making requests.
        let authorize = reqwest::Url::parse(session.get_authorization_url())?;
        assert_eq!(authorize.origin().ascii_serialization(), AUTHORIZATION);
        let response = http.get(authorize).send().await?;
        assert_eq!(response.status(), 302);
        let callback = reqwest::Url::parse(response.headers()["location"].to_str()?)?;
        let mut endpoint = callback.clone();
        endpoint.set_query(None);
        assert_eq!(endpoint.as_str(), LOOPBACK);
        assert_eq!(http.get(callback.clone()).send().await?.status(), 204);
        session.handle_callback_url(callback.as_str()).await?;

        let auth = AuthClient::new(http.clone(), session.auth_manager);
        let transport = StreamableHttpClientTransport::with_client(
            auth,
            StreamableHttpClientTransportConfig::with_uri(resource),
        );
        let client = ().serve(transport).await?;
        let tools = client.list_tools(None).await?;
        assert_eq!(tools.tools.len(), 1);
        assert_eq!(tools.tools[0].name, "echo");
        let answer = client.call_tool(CallToolRequestParams::new("echo")).await?;
        assert_eq!(
            answer.content[0].as_text().map(|t| t.text.as_str()),
            Some("ok")
        );
        client.cancel().await?;

        let evidence: Evidence = http
            .get(format!("{AUTHORIZATION}/evidence/{profile}"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(
            evidence,
            Evidence {
                registrations: u32::from(dcr || dcr_rejected),
                rejected: u32::from(dcr_rejected),
                document: u32::from(!dcr),
                authorise: 1,
                exchange: 1,
                refresh: u32::from(dcr),
                init: 1,
                list: 1,
                calls: 1,
                unauthenticated: 1,
                rejected_token: u32::from(dcr),
            }
        );
        println!("{profile} {evidence:?}");
    }
    verify_stdio().await?;
    Ok(())
}

async fn verify_stdio() -> Result<(), Error> {
    let source = r#"
        import { createInterface } from 'node:readline';
        const pending = createInterface({input: process.stdin});
        for await (const line of pending) {
          const {id, method} = JSON.parse(line);
          if (id === undefined) continue;
          const result = {
            initialize: {protocolVersion: '2025-11-25', serverInfo: {name: 'stdio', version: '1'}, capabilities: {tools: {}}},
            'tools/list': {tools: [{name: 'echo', inputSchema: {type: 'object'}}]},
            'tools/call': {content: [{type: 'text', text: 'ok'}]}
          }[method];
          console.log(JSON.stringify({jsonrpc: '2.0', id, result}));
        }
    "#;
    let mut command = tokio::process::Command::new("node");
    command.args(["--input-type=module", "-e", source]);
    let transport = TokioChildProcess::new(command)?;
    println!(
        "Stdio mock PID {}",
        transport.id().ok_or("missing child PID")?
    );
    let client = ().serve(transport).await?;
    let tools = client.list_tools(None).await?;
    assert_eq!(tools.tools.len(), 1);
    assert_eq!(tools.tools[0].name, "echo");
    let reply = client.call_tool(CallToolRequestParams::new("echo")).await?;
    assert_eq!(
        reply.content[0].as_text().map(|t| t.text.as_str()),
        Some("ok")
    );
    client.cancel().await?;
    println!("stdio initialize=1 list=1 call=1");
    Ok(())
}
