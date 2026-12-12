//! Login tokens for managed Redis (DB-042): an IAM token for Amazon
//! ElastiCache and MemoryDB (a SigV4 presigned `connect` request, minted
//! here, valid 15 minutes), a Google access token for Memorystore, or an
//! Entra token from `az` for Azure Managed Redis and Azure Cache for Redis.
//!
//! A token travels only over TLS, and only to its own cloud's hosts, except
//! Memorystore's, which are private addresses: there `ssl_ca` with
//! Memorystore's CA proves the server.

use crate::backend::{auth_ext, cloud_auth, endpoint};
use crate::config::{Redis, RedisAuth};

/// The scope Memorystore's IAM login accepts.
const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// The Entra resource for Azure's Redis services.
const AZURE_REDIS_RESOURCE: &str = "https://redis.azure.com";

/// The password to log in with when `cfg` borrows a cloud token, or `None`.
pub(super) fn login_token(cfg: &Redis, tls: bool) -> Result<Option<String>, String> {
    if cfg.auth == RedisAuth::Password {
        return Ok(None);
    }
    if !tls {
        return Err("a cloud login token is sent only over TLS: set `sslmode = require`".into());
    }
    let host = cfg.host.to_ascii_lowercase();
    match cfg.auth {
        RedisAuth::Password => Ok(None),
        RedisAuth::ElastiCache | RedisAuth::MemoryDb => {
            if !(host.ends_with(".amazonaws.com") || host.ends_with(".amazonaws.com.cn")) {
                return Err(format!(
                    "refusing to send an AWS login token to `{host}`: ElastiCache and MemoryDB endpoints are under amazonaws.com"
                ));
            }
            let (service, serverless) = match cfg.auth {
                RedisAuth::ElastiCache => ("elasticache", cfg.serverless),
                _ => ("memorydb", false),
            };
            let name = cfg.cache_name.as_deref().ok_or("`cache_name` is missing")?;
            let user = cfg.user.as_deref().ok_or("`user` is missing")?;
            let (creds, region) = cloud_auth::resolve_aws_from_system(cfg.profile.as_deref(), cfg.region.as_deref())?;
            let mut params = vec![("Action", "connect"), ("User", user)];
            if serverless {
                params.push(("ResourceType", "ServerlessCache"));
            }
            cloud_auth::presign_aws_v4(&creds, &region, service, &name.to_ascii_lowercase(), &params, 900).map(Some)
        }
        RedisAuth::Google => {
            let (source, _) = cloud_auth::resolve_gcp_from_system(None, CLOUD_PLATFORM_SCOPE)?;
            source
                .fetch_token(&endpoint::agent(false, &crate::config::TlsTrust::default()))
                .map(Some)
        }
        RedisAuth::Azure => {
            let azure = [".redis.azure.net", ".redis.cache.windows.net"];
            if !azure.iter().any(|suffix| host.ends_with(suffix)) {
                return Err(format!(
                    "refusing to send an Entra token to `{host}`: Azure's Redis endpoints are under redis.azure.net or redis.cache.windows.net"
                ));
            }
            auth_ext::az_access_token(&["--resource", AZURE_REDIS_RESOURCE]).map(Some)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::login_token;
    use crate::config::{Redis, RedisAuth, RedisFlavor};

    fn cfg(host: &str, auth: RedisAuth) -> Redis {
        Redis {
            flavor: RedisFlavor::Redis,
            host: host.into(),
            port: 6379,
            user: Some("app".into()),
            database: 0,
            sslmode: None,
            trust_server_certificate: false,
            tls: Default::default(),
            pins: Vec::new(),
            auth,
            cache_name: Some("my-cache".into()),
            serverless: false,
            region: Some("us-east-1".into()),
            profile: None,
            nodes: Vec::new(),
        }
    }

    #[test]
    fn tokens_need_tls_and_their_own_clouds_hosts() {
        let error = |host: &str, auth, tls| login_token(&cfg(host, auth), tls).unwrap_err();
        assert!(
            error("my-cache.abc.use1.cache.amazonaws.com", RedisAuth::ElastiCache, false).contains("only over TLS")
        );
        assert!(error("cache.evil.example", RedisAuth::ElastiCache, true).contains("amazonaws.com"));
        assert!(error("cache.evil.example", RedisAuth::MemoryDb, true).contains("amazonaws.com"));
        assert!(error("cache.evil.example", RedisAuth::Azure, true).contains("redis.azure.net"));
        assert_eq!(login_token(&cfg("localhost", RedisAuth::Password), false), Ok(None));
    }
}
