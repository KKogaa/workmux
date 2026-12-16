use std::fmt;

use anyhow::{Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

pub const COOKIE_NAME: &str = "wm_token";

pub struct SessionToken(String);

impl SessionToken {
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| anyhow!("Failed to generate token: {e}"))?;
        Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn verify(&self, candidate: &str) -> bool {
        constant_time_eq(
            &Sha256::digest(self.0.as_bytes()),
            &Sha256::digest(candidate.as_bytes()),
        )
    }

    pub fn authorizes(&self, authorization: Option<&str>, cookie: Option<&str>) -> bool {
        let bearer = authorization.and_then(bearer_token);
        let cookies = cookie.into_iter().flat_map(cookie_tokens);
        bearer.into_iter().chain(cookies).any(|t| self.verify(t))
    }

    pub fn set_cookie_header(&self, secure: bool) -> String {
        let secure = if secure { "; Secure" } else { "" };
        format!(
            "{COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/{secure}",
            self.0
        )
    }
}

/// Whether a state-changing request comes from the panel's own pages. Clients
/// that send neither header are not browsers, so no page can drive them.
pub fn verify_csrf_origin(
    origin: Option<&str>,
    host: Option<&str>,
    fetch_site: Option<&str>,
) -> bool {
    if fetch_site.is_some_and(|site| site.eq_ignore_ascii_case("cross-site")) {
        return false;
    }
    origin.is_none_or(|origin| {
        origin
            .split_once("://")
            .zip(host)
            .is_some_and(|((_, authority), host)| authority.eq_ignore_ascii_case(host))
    })
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken([REDACTED])")
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn bearer_token(header: &str) -> Option<&str> {
    let (scheme, token) = header.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn cookie_tokens(header: &str) -> impl Iterator<Item = &str> {
    header
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_256_bits_of_base64url_and_unique() {
        let a = SessionToken::generate().unwrap();
        let b = SessionToken::generate().unwrap();

        assert_eq!(URL_SAFE_NO_PAD.decode(a.expose()).unwrap().len(), 32);
        assert_ne!(a.expose(), b.expose());
    }

    #[test]
    fn debug_output_hides_the_token() {
        let token = SessionToken::generate().unwrap();

        assert!(!format!("{token:?}").contains(token.expose()));
    }

    #[test]
    fn accepts_the_token_as_bearer_or_cookie() {
        let token = SessionToken::generate().unwrap();
        let bearer = format!("Bearer {}", token.expose());
        let cookie = format!("other=1; {COOKIE_NAME}={}", token.expose());

        assert!(token.authorizes(Some(&bearer), None));
        assert!(token.authorizes(None, Some(&cookie)));
    }

    #[test]
    fn rejects_missing_and_wrong_credentials() {
        let token = SessionToken::generate().unwrap();
        let wrong_cookie = format!("{COOKIE_NAME}=nope");
        let wrong_name = format!("x={}", token.expose());

        assert!(!token.authorizes(None, None));
        assert!(!token.authorizes(Some("Bearer nope"), Some(&wrong_cookie)));
        assert!(!token.authorizes(Some(token.expose()), Some(&wrong_name)));
    }

    #[test]
    fn only_the_panels_own_pages_may_post() {
        let host = Some("box.ts.net:8443");
        let own = Some("https://box.ts.net:8443");

        assert!(verify_csrf_origin(own, host, Some("same-origin")));
        assert!(verify_csrf_origin(None, host, None));
        assert!(!verify_csrf_origin(own, host, Some("cross-site")));
        assert!(!verify_csrf_origin(Some("https://box.ts.net"), host, None));
        assert!(!verify_csrf_origin(
            Some("https://evil.example"),
            host,
            None
        ));
        assert!(!verify_csrf_origin(Some("null"), host, None));
        assert!(!verify_csrf_origin(own, None, None));
    }

    #[test]
    fn cookie_is_secure_only_over_https() {
        let token = SessionToken::generate().unwrap();

        assert!(token.set_cookie_header(true).ends_with("; Secure"));
        assert!(!token.set_cookie_header(false).contains("Secure"));
        assert!(
            token
                .set_cookie_header(false)
                .contains("HttpOnly; SameSite=Strict; Path=/")
        );
    }
}
