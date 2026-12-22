//! HTTP client implementation for GPUI asset & image loading.
//!
//! Bridges GPUI's `HttpClient` trait onto `reqwest` running on a shared Tokio
//! runtime, with HTTP/2 keep-alive, streaming response bodies, request
//! cancellation on drop, and a default `User-Agent` header (required by hosts
//! like Imgur that rate-limit requests without one).

use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::anyhow;
use futures::{AsyncReadExt as _, FutureExt as _, TryStreamExt as _, future::BoxFuture};
use gpui::http_client::{
    AsyncBody, HttpClient, Inner, RedirectPolicy, RequestTimeout, Response, Url,
    http::{self, HeaderValue},
};

const DEFAULT_USER_AGENT: &str = "aera/0.1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn build_reqwest_client(
    user_agent: &str,
    redirect_policy: reqwest::redirect::Policy,
) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .user_agent(user_agent)
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(90))
        .http2_keep_alive_interval(Duration::from_secs(15))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .redirect(redirect_policy)
        .build()
        .map_err(|err| format!("failed to build reqwest client: {err}"))
}

/// Reqwest-backed [`HttpClient`] registered on GPUI's `App`.
pub struct AeraHttpClient {
    user_agent: HeaderValue,
    follow_redirects: OnceLock<Result<reqwest::Client, String>>,
    no_redirect: OnceLock<Result<reqwest::Client, String>>,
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
            follow_redirects: OnceLock::new(),
            no_redirect: OnceLock::new(),
        }
    }

    /// Initializes the shared Tokio runtime and default redirect-following
    /// `reqwest::Client` ahead of the first request so cold TLS/runtime setup
    /// does not add latency to the first image or asset load.
    pub fn warmup(&self) {
        let _ = aera_agent_chat::acp_registry::tokio_runtime();
        let _ = self.client_for(None);
    }

    fn client_for(&self, policy: Option<&RedirectPolicy>) -> anyhow::Result<reqwest::Client> {
        let follow = match policy {
            Some(RedirectPolicy::NoFollow | RedirectPolicy::FollowLimit(0)) => false,
            Some(RedirectPolicy::FollowLimit(_) | RedirectPolicy::FollowAll) | None => true,
        };
        let slot = if follow {
            &self.follow_redirects
        } else {
            &self.no_redirect
        };
        let client = slot
            .get_or_init(|| {
                let redirect_policy = if follow {
                    reqwest::redirect::Policy::limited(10)
                } else {
                    reqwest::redirect::Policy::none()
                };
                build_reqwest_client(DEFAULT_USER_AGENT, redirect_policy)
            })
            .as_ref()
            .map_err(|err| anyhow!("{err}"))?;
        Ok(client.clone())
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

            let rt =
                aera_agent_chat::acp_registry::tokio_runtime().map_err(|err| anyhow!("{err}"))?;
            let join_handle = rt.spawn(async move { request_builder.send().await });
            let _abort_on_drop = AbortOnDrop(join_handle.abort_handle());

            let mut response = join_handle
                .await
                .map_err(|err| anyhow!("HTTP worker task failed: {err}"))??;

            let status = response.status().as_u16();
            let version = response.version();
            let headers = std::mem::take(response.headers_mut());
            let empty_body = response.content_length() == Some(0);

            let mut builder = http::Response::builder().status(status).version(version);
            if let Some(resp_headers) = builder.headers_mut() {
                *resp_headers = headers;
            }

            if empty_body {
                return builder.body(AsyncBody::empty()).map_err(|err| anyhow!(err));
            }

            let stream_reader = response
                .bytes_stream()
                .map_err(std::io::Error::other)
                .into_async_read();
            builder
                .body(AsyncBody::from_reader(stream_reader))
                .map_err(|err| anyhow!(err))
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

    #[test]
    fn get_streams_body_chunks_before_response_finishes() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        let (chunk1_read_tx, chunk1_read_rx) = std::sync::mpsc::channel::<()>();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept stream");
            let mut reader = BufReader::new(&mut stream);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read line");
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            drop(reader);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n")
                .expect("write headers");
            stream.write_all(b"hello").expect("write chunk 1");
            stream.flush().expect("flush chunk 1");

            // Wait until the client proves it already received the headers + first chunk.
            chunk1_read_rx.recv().expect("client read chunk 1");

            stream.write_all(b"world").expect("write chunk 2");
            stream.flush().expect("flush chunk 2");
        });

        let client = AeraHttpClient::new();
        let url = format!("http://{addr}/stream");
        let mut resp = futures::executor::block_on(client.get(&url, AsyncBody::default(), true))
            .expect("HTTP GET");
        assert_eq!(resp.status().as_u16(), 200);

        let mut buf = [0u8; 5];
        futures::executor::block_on(resp.body_mut().read_exact(&mut buf)).expect("read chunk 1");
        assert_eq!(&buf, b"hello");

        chunk1_read_tx.send(()).expect("signal chunk 2");

        futures::executor::block_on(resp.body_mut().read_exact(&mut buf)).expect("read chunk 2");
        assert_eq!(&buf, b"world");

        let mut eof = Vec::new();
        futures::executor::block_on(resp.body_mut().read_to_end(&mut eof)).expect("read eof");
        assert_eq!(eof, Vec::<u8>::new());

        server.join().expect("server thread");
    }
}
