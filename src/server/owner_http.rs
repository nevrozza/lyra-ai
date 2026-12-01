//! Common loopback owner UI boundary. An owner URL has a separate ephemeral
//! bearer secret in the fragment, never sent to the server or compute peer.
use std::{io::{self, IsTerminal}, net::SocketAddr};
use axum::{http::{HeaderMap, StatusCode, Method, header}, extract::Request, response::{Response, IntoResponse}};
use crate::client_pairing::Token;

pub(super) struct Owner {
    host: String,
    token: Token,
}

impl Owner {
    pub(super) fn new(address: SocketAddr) -> io::Result<Self> {
        if !address.ip().is_loopback() { return Err(io::Error::other("Owner UI must bind loopback")); }
        Ok(Self { host: address.to_string(), token: Token::generate()? })
    }

    pub(super) fn host(&self) -> &str { &self.host }

    pub(super) fn private_url(&self) -> String {
        format!("http://{}/#{}", self.host, self.token.expose())
    }

    pub(super) fn print_url(&self, name: &str) {
        if io::stdout().is_terminal() {
            println!("{name}: {}", self.private_url());
        } else {
            println!("{name}: http://{}/ (owner URL requires an interactive launch)", self.host);
        }
    }

    pub(super) fn check(&self, request: &Request, mcp: Option<&Token>) -> Result<(), StatusCode> {
        let headers = request.headers();
        let host = headers.get(header::HOST).and_then(|value| value.to_str().ok());
        let origin = headers.get(header::ORIGIN);
        let expected = format!("http://{}", self.host);
        let same_origin = origin.is_some_and(|value| value.as_bytes() == expected.as_bytes());
        let path = request.uri().path();
        let local = path.starts_with("/local/");
        if host != Some(self.host.as_str()) || (origin.is_some() && !same_origin)
            || (local && request.method() != Method::GET && !same_origin) {
            return Err(StatusCode::FORBIDDEN);
        }
        let required = if local { Some(&self.token) }
            else if path == "/mcp" { Some(mcp.ok_or(StatusCode::FORBIDDEN)?) } else { None };
        if required.is_some_and(|token| !authorized(headers, token)) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(())
    }
}

fn authorized(headers: &HeaderMap, token: &Token) -> bool {
    headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer ")).is_some_and(|value| token.matches(value))
}

pub(super) async fn script() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("owner-ui.js"))
}

pub(super) async fn style() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("paired-client/style.css"))
}

pub(super) fn rejection(status: StatusCode) -> Response {
    if status == StatusCode::UNAUTHORIZED {
        (status, [(header::WWW_AUTHENTICATE, "Bearer")]).into_response()
    } else { status.into_response() }
}

pub(super) fn protect(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
    headers.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"));
    response
}
