//! One external MCP server, as the `mcp_servers` table holds it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub id: String,
    /// 1–64 letters, digits, `-` or `_`; never `patterm`.
    pub name: String,
    pub transport: Transport,
    pub enabled: bool,
    pub delivery: Delivery,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        /// Static headers; they win over nothing but `Authorization` from
        /// a managed sign-in.
        headers: BTreeMap<String, String>,
        auth: Auth,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "auth", rename_all = "lowercase")]
pub enum Auth {
    None,
    /// Patterm signs in. Configured client ID, secret and space-separated
    /// scopes win over discovery.
    Oauth {
        client_id: Option<String>,
        client_secret: Option<String>,
        scopes: Option<String>,
    },
}

/// How a harness without its own code mode reaches the server: through
/// Patterm's `execute` namespaces, or natively. OpenCode always gets it
/// natively.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    Codemode,
    Direct,
}

impl ServerConfig {
    pub fn http(&self) -> Option<(&str, &BTreeMap<String, String>, &Auth)> {
        match &self.transport {
            Transport::Http { url, headers, auth } => Some((url, headers, auth)),
            Transport::Stdio { .. } => None,
        }
    }

    /// Patterm supplies its headers: a sign-in or static headers. The
    /// harness can't be handed the URL alone.
    pub fn managed_headers(&self) -> bool {
        matches!(&self.transport, Transport::Http { headers, auth, .. }
            if matches!(auth, Auth::Oauth { .. }) || !headers.is_empty())
    }
}

/// Where the hub and token service read server configuration. The server
/// backs it with the `mcp_servers` table; reads are per use, so an edit
/// takes effect on the next request.
#[async_trait::async_trait]
pub trait ServerSource: Send + Sync + 'static {
    async fn server(&self, id: &str) -> Option<ServerConfig>;
}
