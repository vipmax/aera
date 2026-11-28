//! HTTP client implementation for GPUI asset & image loading.
//!
//! Bridges GPUI's `HttpClient` trait onto `reqwest` running on a shared Tokio
//! runtime via `async_channel`, ensuring a default `User-Agent` header is sent
//! (required by hosts like Imgur that rate-limit requests without one).

use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::anyhow;
use futures::{AsyncReadExt as _, FutureExt as _, future::BoxFuture};
use gpui::http_client::{
    AsyncBody, HttpClient, Inner, RedirectPolicy, RequestTimeout, Response, Url,
    http::{self, HeaderValue},
};

const DEFAULT_USER_AGENT: &str = "aera/0.1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

static TOKIO_RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn tokio_runtime() -> &'static tokio::runtime::Runtime {
    TOKIO_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to initialize tokio runtime for HTTP client")
    })
}

struct ClientPair {
    follow_redirects: reqwest::Client,
    no_redirect: reqwest::Client,
}

impl ClientPair {
    fn build(user_agent: &str) -> Result<Self, String> {
        let base_builder = |redirect_policy: reqwest::redirect::Policy| {
            reqwest::Client::builder()
                .use_rustls_tls()
                .user_agent(user_agent)
                .connect_timeout(CONNECT_TIMEOUT)
                .tcp_keepalive(Duration::from_secs(30))
                .pool_idle_timeout(Duration::from_secs(30))
                .redirect(redirect_policy)
                .build()
                .map_err(|err| format!("failed to build reqwest client: {err}"))
        };

        Ok(Self {
            follow_redirects: base_builder(reqwest::redirect::Policy::limited(10))?,
            no_redirect: base_builder(reqwest::redirect::Policy::none())?,
        })
    }
}

/// Reqwest-backed [`HttpClient`] registered on GPUI's `App`.
pub struct AeraHttpClient {
    user_agent: HeaderValue,
    clients: OnceLock<Result<ClientPair, String>>,
}

impl fmt::Debug for AeraHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AeraHttpClient")
            .field("user_agent", &self.user_agent)
            .finish_non_exhaustive()
    }
}

impl AeraHttpClient {
    pub fn new() -> Self {
        Self {
            user_agent: HeaderValue::from_static(DEFAULT_USER_AGENT),
            clients: OnceLock::new(),
        }
    }

    fn client_for(&self, policy: Option<&RedirectPolicy>) -> anyhow::Result<reqwest::Client> {
        let pair = self
            .clients
            .get_or_init(|| ClientPair::build(DEFAULT_USER_AGENT))
            .as_ref()
            .map_err(|err| anyhow!("{err}"))?;

        let follow = match policy {
            Some(RedirectPolicy::NoFollow | RedirectPolicy::FollowLimit(0)) => false,
            Some(RedirectPolicy::FollowLimit(_) | RedirectPolicy::FollowAll) | None => true,
        };
        Ok(if follow {
            pair.follow_redirects.clone()
        } else {
            pair.no_redirect.clone()
        })
    }
}

impl HttpClient for AeraHttpClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        req: http::Request<AsyncBody>,
    ) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let (mut parts, body) = req.into_parts();
        let redirect_policy = parts.extensions.remove::<RedirectPolicy>();
        let timeout = parts
            .extensions
            .remove::<RequestTimeout>()
            .map_or(DEFAULT_REQUEST_TIMEOUT, |t| t.0);
        let client_res = self.client_for(redirect_policy.as_ref());

        async move {
            let client = client_res?;
            let body_bytes = read_async_body(body).await?;

            let mut request_builder = client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers)
                .timeout(timeout);
            if let Some(bytes) = body_bytes {
                request_builder = request_builder.body(bytes);
            }

            let (tx, rx) = async_channel::bounded(1);
            tokio_runtime().spawn(async move {
                let result = execute_request(request_builder).await;
                let _ = tx.send(result).await;
            });

            rx.recv()
                .await
                .map_err(|_| anyhow!("HTTP worker task exited before sending response"))?
        }
        .boxed()
    }
}

async fn read_async_body(body: AsyncBody) -> anyhow::Result<Option<Vec<u8>>> {
    match body.0 {
        Inner::Empty => Ok(None),
        Inner::Bytes(cursor) => Ok(Some(cursor.into_inner().to_vec())),
        Inner::AsyncReader(mut reader) => {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).await?;
            Ok(Some(buf))
        }
    }
}

async fn execute_request(
    request_builder: reqwest::RequestBuilder,
) -> anyhow::Result<Response<AsyncBody>> {
    let response = request_builder.send().await?;
    let status = response.status().as_u16();
    let version = response.version();
    let headers = response.headers().clone();
    let bytes = response.bytes().await?;

    let mut builder = http::Response::builder().status(status).version(version);
    if let Some(resp_headers) = builder.headers_mut() {
        *resp_headers = headers;
    }
    builder
        .body(AsyncBody::from_bytes(bytes))
        .map_err(|err| anyhow!(err))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    use futures::AsyncReadExt as _;
    use gpui::http_client::{AsyncBody, HttpClient as _};

    use super::AeraHttpClient;

    #[test]
    fn get_sends_user_agent_and_follows_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let addr = listener.local_addr().expect("local addr");

        let server = std::thread::spawn(move || {
            // 1st request: /redirect -> 302 to /asset
            {
                let (mut stream, _) = listener.accept().expect("accept 1");
                let mut reader = BufReader::new(&mut stream);
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("read line");
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    lines.push(line);
                }
                assert!(lines.iter().any(|l| l.starts_with("GET /redirect ")));
                assert!(
                    lines
                        .iter()
                        .any(|l| l.to_ascii_lowercase().starts_with("user-agent: aera/0.1")),
                    "missing User-Agent header: {lines:?}"
                );
                drop(reader);
                stream
                    .write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: /asset\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .expect("write 302");
            }

            // 2nd request: /asset -> 200 OK
            {
                let (mut stream, _) = listener.accept().expect("accept 2");
                let mut reader = BufReader::new(&mut stream);
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("read line");
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    lines.push(line);
                }
                assert!(lines.iter().any(|l| l.starts_with("GET /asset ")));
                drop(reader);
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                    )
                    .expect("write 200");
            }
        });

        let client = AeraHttpClient::new();
        let url = format!("http://{addr}/redirect");
        let mut resp = futures::executor::block_on(client.get(&url, AsyncBody::default(), true))
            .expect("HTTP GET");
        assert_eq!(resp.status().as_u16(), 200);
        let mut body = Vec::new();
        futures::executor::block_on(resp.body_mut().read_to_end(&mut body)).expect("read body");
        assert_eq!(body, b"hello");

        server.join().expect("server thread");
    }
}
