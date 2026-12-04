//! Common loopback owner UI boundary. Browser sessions redeem an owner-issued
//! one-use code; legacy interactive CLI URLs remain supported. Neither credential
//! is sent to a compute peer.
use std::{io::{self, IsTerminal}, net::SocketAddr, sync::Mutex, time::{Duration,Instant}};
use axum::{http::{HeaderMap, StatusCode, Method, header}, extract::Request, response::{Response, IntoResponse}};
use crate::client_pairing::Token;

pub struct Owner {
    host: String,
    token: Token,
    browser_ticket: Mutex<Option<(Token,Instant)>>,
}

impl Owner {
    pub fn new(address: SocketAddr) -> io::Result<Self> {
        if !address.ip().is_loopback() { return Err(io::Error::other("Owner UI must bind loopback")); }
        Ok(Self { host: address.to_string(), token: Token::generate()?, browser_ticket: Mutex::new(None) })
    }

    pub fn host(&self) -> &str { &self.host }

    pub fn private_url(&self) -> String {
        format!("http://{}/#{}", self.host, self.token.expose())
    }

    /// One-use, short-lived code for authenticating a new local browser.
    pub fn browser_code(&self) -> io::Result<String> {
        let ticket=Token::generate()?;
        let code=ticket.expose();
        *self.browser_ticket.lock().map_err(|_|io::Error::other("Browser ticket unavailable"))?=
            Some((ticket,Instant::now()+Duration::from_secs(60)));
        Ok(code)
    }

    pub fn redeem_browser_ticket(&self, headers:&HeaderMap) -> Result<String,StatusCode> {
        let origin=format!("http://{}",self.host);
        if headers.get(header::HOST).and_then(|v|v.to_str().ok())!=Some(self.host.as_str()) ||
            !headers.get(header::ORIGIN).is_some_and(|v|v.as_bytes()==origin.as_bytes()) {
            return Err(StatusCode::FORBIDDEN);
        }
        let mut pending=self.browser_ticket.lock().map_err(|_|StatusCode::INTERNAL_SERVER_ERROR)?;
        let (ticket,deadline)=pending.as_ref().ok_or(StatusCode::UNAUTHORIZED)?;
        if Instant::now()>=*deadline || !authorized(headers,ticket) { return Err(StatusCode::UNAUTHORIZED); }
        *pending=None;
        Ok(self.token.expose())
    }

    pub fn print_url(&self, name: &str) {
        if io::stdout().is_terminal() {
            println!("{name}: {}", self.private_url());
        } else {
            println!("{name}: http://{}/ (owner URL requires an interactive launch)", self.host);
        }
    }

    /// Same owner fragment credential, explicitly supplied in an Authorization
    /// header for the shared dashboard. No cookies (which are port-agnostic),
    /// URL query secrets, or authentication by loopback alone.
    pub fn check_dashboard(&self, request: &Request) -> Result<(), StatusCode> {
        self.check(request, None)?;
        if request.method() != Method::GET
            && !request.headers().get(header::ORIGIN).is_some_and(|origin|
                origin.as_bytes() == format!("http://{}", self.host).as_bytes()) {
            return Err(StatusCode::FORBIDDEN);
        }
        if !authorized(request.headers(), &self.token) { return Err(StatusCode::UNAUTHORIZED); }
        Ok(())
    }

    pub fn check(&self, request: &Request, mcp: Option<&Token>) -> Result<(), StatusCode> {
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

pub async fn script() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("owner-ui.js"))
}

pub async fn style() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("owner-style.css"))
}

pub fn rejection(status: StatusCode) -> Response {
    if status == StatusCode::UNAUTHORIZED {
        (status, [(header::WWW_AUTHENTICATE, "Bearer")]).into_response()
    } else { status.into_response() }
}

pub fn protect(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
    headers.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"));
    response
}

#[cfg(test)]
mod browser_tests {
    use super::*;
    #[test]
    fn ticket_requires_same_origin_and_is_consumed_once() {
        let owner=Owner::new("127.0.0.1:8787".parse().unwrap()).unwrap();
        let ticket=owner.browser_code().unwrap();
        let mut h=HeaderMap::new();
        h.insert(header::HOST,"127.0.0.1:8787".parse().unwrap());
        h.insert(header::AUTHORIZATION,format!("Bearer {ticket}").parse().unwrap());
        assert_eq!(owner.redeem_browser_ticket(&h).unwrap_err(),StatusCode::FORBIDDEN);
        h.insert(header::ORIGIN,"http://127.0.0.1:8787".parse().unwrap());
        assert_eq!(owner.redeem_browser_ticket(&h).unwrap(),owner.token.expose());
        assert_eq!(owner.redeem_browser_ticket(&h).unwrap_err(),StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn replacement_and_expiry_invalidate_old_browser_codes() {
        let owner=Owner::new("127.0.0.1:8787".parse().unwrap()).unwrap();
        let old=owner.browser_code().unwrap();
        let new=owner.browser_code().unwrap();
        let mut h=HeaderMap::new();
        h.insert(header::HOST,"127.0.0.1:8787".parse().unwrap());
        h.insert(header::ORIGIN,"http://127.0.0.1:8787".parse().unwrap());
        h.insert(header::AUTHORIZATION,format!("Bearer {old}").parse().unwrap());
        assert_eq!(owner.redeem_browser_ticket(&h).unwrap_err(),StatusCode::UNAUTHORIZED);
        h.insert(header::AUTHORIZATION,format!("Bearer {new}").parse().unwrap());
        {
            let mut pending=owner.browser_ticket.lock().unwrap();
            pending.as_mut().unwrap().1=Instant::now();
        }
        assert_eq!(owner.redeem_browser_ticket(&h).unwrap_err(),StatusCode::UNAUTHORIZED);
    }
}
