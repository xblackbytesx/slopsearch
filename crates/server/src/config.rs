use anyhow::{Context, Result, bail};
use base64::Engine as _;

/// Who may search (AGENTS.md decision 11). Declared by the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Anyone; preferences in a cookie, signing in optional.
    Open,
    /// Signed-in accounts only; people join by invite.
    Closed,
}

pub struct Config {
    pub database_url: String,
    pub bind: String,
    pub access: Access,
    /// Master key for provider and LLM keys at rest (32 bytes). Required
    /// from the first start, so it exists before the first key does.
    pub secret_key: [u8; 32],
    /// `Secure` on cookies. On by default; turn off only for a plain-http LAN
    /// setup, or browsers will not send the cookies back.
    pub cookie_secure: bool,
    /// This server as people reach it (`https://search.example.com`), for
    /// invite links and the OpenSearch description. Without it the
    /// request's own host is used.
    pub public_url: Option<String>,
    /// `SLOPSEARCH_BEHIND_PROXY`: the right-most `X-Forwarded-For` entry is
    /// the client (what Traefik saw). Declared, never guessed: off, the
    /// header is ignored, because anyone can send one.
    pub behind_proxy: bool,
    /// `SLOPSEARCH_CONTACT`: the contact in the providers' User-Agent
    /// (Wikimedia requires one). Default: the project's repository.
    pub contact: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            database_url: var("DATABASE_URL").context("DATABASE_URL is required")?,
            bind: var("SLOPSEARCH_BIND").unwrap_or_else(|| "0.0.0.0:8080".into()),
            access: access(var("SLOPSEARCH_ACCESS").as_deref())?,
            secret_key: secret_key(var("SLOPSEARCH_SECRET_KEY").as_deref())?,
            cookie_secure: !is_off(var("SLOPSEARCH_COOKIE_SECURE").as_deref()),
            public_url: public_url(var("SLOPSEARCH_PUBLIC_URL").as_deref())?,
            behind_proxy: is_on(var("SLOPSEARCH_BEHIND_PROXY").as_deref()),
            contact: contact(var("SLOPSEARCH_CONTACT").as_deref())?,
        })
    }
}

/// A typo must not quietly open a closed instance, so anything but the two
/// words is an error at startup.
pub fn access(v: Option<&str>) -> Result<Access> {
    match v {
        None | Some("open") => Ok(Access::Open),
        Some("closed") => Ok(Access::Closed),
        Some(other) => bail!("SLOPSEARCH_ACCESS must be `open` or `closed`, not `{other}`"),
    }
}

fn is_off(v: Option<&str>) -> bool {
    matches!(v, Some("false" | "0" | "no"))
}

fn is_on(v: Option<&str>) -> bool {
    matches!(v, Some("true" | "1" | "yes"))
}

/// Declared, never generated on the fly: a key made at startup and lost with
/// the container would silently orphan every stored key.
pub fn secret_key(v: Option<&str>) -> Result<[u8; 32]> {
    let Some(v) = v else {
        bail!("SLOPSEARCH_SECRET_KEY is required: 32 random bytes, base64 (`head -c 32 /dev/urandom | base64`)")
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(v)
        .context("SLOPSEARCH_SECRET_KEY must be base64 (`head -c 32 /dev/urandom | base64`)")?;
    bytes.try_into().map_err(|b: Vec<u8>| anyhow::anyhow!("SLOPSEARCH_SECRET_KEY must be 32 bytes, got {}", b.len()))
}

pub fn public_url(v: Option<&str>) -> Result<Option<String>> {
    let Some(v) = v else { return Ok(None) };
    if !(v.starts_with("https://") || v.starts_with("http://")) {
        bail!("SLOPSEARCH_PUBLIC_URL must start with https:// (or http:// on a LAN)");
    }
    Ok(Some(v.trim_end_matches('/').to_string()))
}

/// A URL or an email address; it lands inside a header, so no controls or
/// parentheses.
pub fn contact(v: Option<&str>) -> Result<String> {
    let Some(v) = v else { return Ok(crate::engine::DEFAULT_CONTACT.to_string()) };
    if v.len() > 200 || !v.chars().all(|c| c.is_ascii_graphic() && c != '(' && c != ')') {
        bail!("SLOPSEARCH_CONTACT must be a URL or an email address without spaces");
    }
    Ok(v.to_string())
}

/// Trimmed; empty means unset.
fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_is_open_by_default_and_strict() {
        assert_eq!(access(None).unwrap(), Access::Open);
        assert_eq!(access(Some("open")).unwrap(), Access::Open);
        assert_eq!(access(Some("closed")).unwrap(), Access::Closed);
        assert!(access(Some("Closed")).is_err(), "a typo must not leave it open");
        assert!(access(Some("private")).is_err());
    }

    #[test]
    fn secret_key_must_be_32_base64_bytes() {
        assert!(secret_key(None).is_err());
        assert!(secret_key(Some("not base64!")).is_err());
        assert!(secret_key(Some("c2hvcnQ=")).is_err());
        assert_eq!(
            secret_key(Some("ZGV2LW9ubHktZGV2LW9ubHktZGV2LW9ubHktZGV2LW8=")).unwrap(),
            *b"dev-only-dev-only-dev-only-dev-o"
        );
    }

    #[test]
    fn public_url_is_a_base_url() {
        assert_eq!(public_url(None).unwrap(), None);
        assert_eq!(public_url(Some("https://s.example.com/")).unwrap().as_deref(), Some("https://s.example.com"));
        assert!(public_url(Some("s.example.com")).is_err());
    }

    #[test]
    fn contact_defaults_to_the_repository() {
        assert_eq!(contact(None).unwrap(), crate::engine::DEFAULT_CONTACT);
        assert_eq!(contact(Some("ops@example.org")).unwrap(), "ops@example.org");
        assert!(contact(Some("two words")).is_err());
        assert!(contact(Some("x) evil (y")).is_err());
    }

    #[test]
    fn switches_default_safe() {
        assert!(!is_off(None), "cookie Secure stays on unless turned off");
        assert!(!is_on(None), "X-Forwarded-For is ignored unless declared");
        assert!(is_on(Some("true")) && is_off(Some("false")));
    }
}
