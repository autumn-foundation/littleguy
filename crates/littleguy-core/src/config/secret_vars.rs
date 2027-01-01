//! The environment variables that a config reads as a secret.
//!
//! Code that runs as `lg`, such as the `host` backend of `run_code`, must
//! not get them. The config can name any variable for a secret, so a list
//! of fixed names and ends misses some. This list holds each name that
//! the config itself names. The scan of a patch and of a branch reads it
//! too, so no such value reaches a repository.

use super::{Config, GateBackend, McpTransport, Replica};

impl Config {
    /// Each environment variable that the config reads as a secret or
    /// hands to an MCP server, with no repeat: the tokens of `[hooks]`, the
    /// bearer of `[chat_relay]`, the bucket keys and the fleet token of
    /// `[durability]`, the key of `[memory.embeddings]`, the `env` list of
    /// each stdio MCP server and the `bearer_env` of each HTTP one, the
    /// token of the remote San Mateo and the client secret of each
    /// integration, the token of the git proxy, the bearer of `[telemetry]`,
    /// and the key of `[gate]`.
    #[must_use]
    pub fn secret_vars(&self) -> Vec<String> {
        let mut names: Vec<&str> = Vec::new();
        if let Some(hooks) = &self.hooks {
            names.push(&hooks.token_env);
            names.extend(hooks.owner_token_env.as_deref());
        }
        if let Some(relay) = &self.chat_relay {
            names.push(&relay.bearer_env);
        }
        if let Some(durability) = &self.durability {
            if let Replica::S3(bucket) = &durability.replica {
                names.push(&bucket.access_key_id_env);
                names.push(&bucket.secret_access_key_env);
            }
            if let Some(ownership) = &durability.ownership {
                names.push(&ownership.token_env);
            }
        }
        if let Some(embeddings) = &self.memory.embeddings {
            names.extend(embeddings.key_env.as_deref());
        }
        for server in &self.mcp {
            match &server.transport {
                McpTransport::Stdio { env, .. } => names.extend(env.iter().map(String::as_str)),
                McpTransport::Http { bearer_env, .. } => names.extend(bearer_env.as_deref()),
            }
        }
        if let Some(san_mateo) = &self.san_mateo {
            if let Some(remote) = &san_mateo.remote {
                names.push(remote.token_var());
            }
            for integration in &san_mateo.integrations {
                names.extend(integration.client_secret_env.as_deref());
            }
        }
        if let Some(projects) = &self.projects {
            names.extend(projects.git_token_env.as_deref());
        }
        if let Some(telemetry) = &self.telemetry {
            names.extend(telemetry.bearer_env.as_deref());
        }
        if let Some(GateBackend::Jev { key_env, .. }) = self.gate.as_ref().map(|gate| &gate.backend)
        {
            names.push(key_env);
        }
        let mut vars: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            if !vars.iter().any(|known| known == name) {
                vars.push(name.to_owned());
            }
        }
        vars
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(text: &str) -> Vec<String> {
        Config::parse(&format!("owner = \"m\"\n{text}"))
            .unwrap()
            .secret_vars()
    }

    #[test]
    fn a_config_with_no_secret_names_none() {
        assert_eq!(vars(""), Vec::<String>::new());
    }

    #[test]
    fn each_mcp_server_names_its_variables() {
        let names = vars(
            "[[mcp.server]]\nid = \"gh\"\ncommand = \"gh-mcp\"\nenv = [\"GH_PAT_X\", \"MCP_DB\"]\n\
             [[mcp.server]]\nid = \"zerg\"\nurl = \"https://zerg.example/mcp\"\n\
             bearer_env = \"ZERG_MCP\"\n\
             [[mcp.server]]\nid = \"open\"\nurl = \"https://open.example/mcp\"\n\
             [[mcp.server]]\nid = \"again\"\ncommand = \"x\"\nenv = [\"MCP_DB\"]\n",
        );
        assert_eq!(names, ["GH_PAT_X", "MCP_DB", "ZERG_MCP"]);
    }

    #[test]
    fn each_section_names_the_variable_of_its_secret() {
        let names = vars(
            "[hooks]\ntoken_env = \"HOOK_T\"\nowner_token_env = \"HOOK_OWNER\"\n\
             [chat_relay]\nurl = \"https://zerg.example/chat/v1\"\nbearer_env = \"RELAY_B\"\n\
             [durability]\n[durability.replica.s3]\nbucket = \"b\"\n\
             access_key_id_env = \"S3_ID\"\nsecret_access_key_env = \"S3_SEC\"\n\
             [durability.ownership]\nurl = \"https://zerg.example/fleet/ownership\"\n\
             host = \"lg-m\"\ntoken_env = \"FLEET_T\"\n\
             [memory.embeddings]\nurl = \"https://e.example/v1\"\nmodel = \"m\"\n\
             dimensions = 8\nkey_env = \"EMBED_K\"\n\
             [telemetry]\nendpoint = \"https://otel.example\"\nbearer_env = \"OTEL_B\"\n\
             [gate]\nkey_env = \"GATE_K\"\n",
        );
        assert_eq!(
            names,
            [
                "HOOK_T",
                "HOOK_OWNER",
                "RELAY_B",
                "S3_ID",
                "S3_SEC",
                "FLEET_T",
                "EMBED_K",
                "OTEL_B",
                "GATE_K"
            ]
        );
        let names = vars(
            "[san_mateo]\nremote = { url = \"https://zerg.example/sm\", bearer_env = \"SM_B\" }\n",
        );
        assert_eq!(names, ["SM_B"]);
        let names = vars(
            "[san_mateo]\nremote = { url = \"https://zerg.example\", token_env = \"SM_G\" }\n\
             [[san_mateo.integration]]\nkey = \"gh\"\nprovider = \"github\"\n\
             [projects]\ngit_url = \"https://zerg.example/git\"\ngit_token_env = \"GIT_T\"\n\
             [[projects.project]]\nname = \"app\"\nintegration = \"gh\"\nrepo = \"a/b\"\n",
        );
        assert_eq!(names, ["SM_G", "GIT_T"]);
        let names = vars(
            "[san_mateo]\n[[san_mateo.integration]]\nkey = \"google\"\nprovider = \"google\"\n\
             client_id = \"c\"\nclient_secret_env = \"G_SECRET\"\n\
             [[san_mateo.integration]]\nkey = \"gh\"\nprovider = \"github\"\n",
        );
        assert_eq!(names, ["G_SECRET"]);
        // The default hook token counts too.
        assert_eq!(vars("[hooks]\n"), [super::super::DEFAULT_HOOKS_TOKEN_ENV]);
    }
}
