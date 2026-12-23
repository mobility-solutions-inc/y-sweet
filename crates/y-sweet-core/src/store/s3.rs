use super::{Result, StoreError};
use crate::store::Store;
use async_trait::async_trait;
use reqwest::{Client, Method, Response, StatusCode, Url};
use rusty_s3::{Bucket, Credentials, S3Action};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
mod tls;

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct S3Config {
    pub key: String,
    pub endpoint: String,
    pub secret: String,
    pub token: Option<String>,
    pub bucket: String,
    pub region: String,
    pub bucket_prefix: Option<String>,

    // Use old path-style URLs, needed to support some S3-compatible APIs (including some minio setups)
    pub path_style: bool,
}

const PRESIGNED_URL_DURATION: Duration = Duration::from_secs(60 * 60);

/// How long S3 may take to answer, or to send the next part of a document. Without a limit, a
/// request that S3 never answers would block its document until the server restarts. Kubernetes
/// kills a server that takes longer than 30 seconds to stop, so this leaves time to try again.
const TIMEOUT: Duration = Duration::from_secs(20);

/// How long an upload may take. A slow one looks the same as one that S3 never answers, so a large
/// document gets more time: 20 seconds for each MB. The connection can still be too slow for that,
/// so each failure doubles the time for the document's next upload (up to 8 times as long), and
/// each success halves it again.
fn upload_timeout(bytes: usize, doublings: u32) -> Duration {
    (TIMEOUT + Duration::from_micros(20 * bytes as u64)) * 2u32.pow(doublings)
}

/// Waits for an answer, but not longer than `TIMEOUT`. In a Cloudflare worker, there is no limit.
async fn limited<T>(answer: impl Future<Output = reqwest::Result<T>>) -> Result<T> {
    #[cfg(not(target_arch = "wasm32"))]
    let answer = tokio::time::timeout(TIMEOUT, answer)
        .await
        .map_err(|_| StoreError::ConnectionError(format!("No answer within {TIMEOUT:?}.")))?;
    #[cfg(target_arch = "wasm32")]
    let answer = answer.await;
    answer.map_err(connection_error)
}

fn connection_error(mut error: reqwest::Error) -> StoreError {
    // The query contains the signature. Anyone who finds it in a log could access the object.
    if let Some(url) = error.url_mut() {
        url.set_query(None);
    }
    StoreError::ConnectionError(format!("{:#}", anyhow::Error::from(error)))
}

pub struct S3Store {
    bucket: Bucket,
    _bucket_checked: OnceLock<()>,
    client: Client,
    /// How many times the time for an upload is doubled, for each key where that isn't 0.
    doublings: Mutex<HashMap<String, u32>>,
    credentials: Credentials,
    prefix: Option<String>,
}

impl S3Store {
    pub fn new(config: S3Config) -> Self {
        let credentials = if let Some(token) = config.token {
            Credentials::new_with_token(config.key, config.secret, token)
        } else {
            Credentials::new(config.key, config.secret)
        };
        let endpoint: Url = config.endpoint.parse().expect("endpoint is a valid url");

        let path_style = if config.path_style {
            rusty_s3::UrlStyle::Path
        } else if endpoint.host_str() == Some("localhost") {
            // Since this was the old behavior before we added AWS_S3_USE_PATH_STYLE,
            // we continue to support it, but complain a bit.
            tracing::warn!("Inferring path-style URLs for localhost for backwards-compatibility. This behavior may change in the future. Set AWS_S3_USE_PATH_STYLE=true to ensure that path-style URLs are used.");
            rusty_s3::UrlStyle::Path
        } else {
            rusty_s3::UrlStyle::VirtualHost
        };

        let bucket = Bucket::new(endpoint, path_style, config.bucket, config.region)
            .expect("Url has a valid scheme and host");
        #[cfg(not(target_arch = "wasm32"))]
        let client = tls::client();
        #[cfg(target_arch = "wasm32")]
        let client = Client::new();

        S3Store {
            bucket,
            _bucket_checked: OnceLock::new(),
            client,
            doublings: Mutex::default(),
            credentials,
            prefix: config.bucket_prefix,
        }
    }

    async fn store_request<'a, A: S3Action<'a>>(
        &self,
        method: Method,
        action: A,
        upload: Option<(Duration, Vec<u8>)>,
    ) -> Result<Response> {
        let url = action.sign(PRESIGNED_URL_DURATION);
        let request = self.client.request(method, url);

        let response = if let Some((timeout, body)) = upload {
            let request = request.timeout(timeout).body(body);
            request.send().await.map_err(connection_error)?
        } else {
            limited(request.send()).await?
        };

        match response.status() {
            StatusCode::OK => Ok(response),
            StatusCode::NOT_FOUND => Err(StoreError::DoesNotExist(
                "Received NOT_FOUND from S3-compatible API.".to_string(),
            )),
            StatusCode::FORBIDDEN => Err(StoreError::NotAuthorized(
                "Received FORBIDDEN from S3-compatible API.".to_string(),
            )),
            StatusCode::UNAUTHORIZED => Err(StoreError::NotAuthorized(
                "Received UNAUTHORIZED from S3-compatible API.".to_string(),
            )),
            _ => Err(StoreError::ConnectionError(format!(
                "Received {} from S3-compatible API.",
                response.status()
            ))),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn read_response_bytes(mut response: Response) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        while let Some(part) = limited(response.chunk()).await? {
            bytes.extend_from_slice(&part);
        }
        Ok(bytes)
    }

    #[cfg(target_arch = "wasm32")]
    async fn read_response_bytes(response: Response) -> Result<Vec<u8>> {
        Ok(limited(response.bytes()).await?.to_vec())
    }

    /// Checks the bucket. Does nothing if that succeeded before.
    pub async fn init(&self) -> Result<()> {
        if self._bucket_checked.get().is_none() {
            self.check().await?;
            self._bucket_checked.get_or_init(|| ());
        }
        Ok(())
    }

    /// Asks S3 whether the bucket exists and whether the credentials are valid.
    pub async fn check(&self) -> Result<()> {
        let action = self.bucket.head_bucket(Some(&self.credentials));
        let result = self.store_request(Method::HEAD, action, None).await;

        match result {
            // Normally a 404 indicates that we are attempting to fetch an object that does
            // not exist, but we have only attempted to retrieve a bucket, so here it
            // indicates that the bucket does not exist.
            Err(StoreError::DoesNotExist(_)) => Err(StoreError::BucketDoesNotExist(
                "Bucket does not exist.".to_string(),
            )),
            Err(e) => Err(e),
            Ok(_) => Ok(()),
        }
    }

    fn prefixed_key(&self, key: &str) -> String {
        if let Some(path_prefix) = &self.prefix {
            format!("{}/{}", path_prefix, key)
        } else {
            key.to_string()
        }
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.init().await?;
        let prefixed_key = self.prefixed_key(key);
        let object_get = self
            .bucket
            .get_object(Some(&self.credentials), &prefixed_key);
        let response = self.store_request(Method::GET, object_get, None).await;

        match response {
            Ok(response) => Ok(Some(Self::read_response_bytes(response).await?)),
            Err(StoreError::DoesNotExist(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn set(&self, key: &str, value: Vec<u8>) -> Result<()> {
        self.init().await?;
        let prefixed_key = self.prefixed_key(key);
        let action = self
            .bucket
            .put_object(Some(&self.credentials), &prefixed_key);

        let doublings = self.doublings.lock().unwrap().remove(key).unwrap_or(0);
        let upload = (upload_timeout(value.len(), doublings), value);
        let result = self.store_request(Method::PUT, action, Some(upload)).await;
        let doublings = match result {
            Ok(_) => doublings.saturating_sub(1),
            Err(_) => (doublings + 1).min(3),
        };
        if doublings > 0 {
            self.doublings
                .lock()
                .unwrap()
                .insert(key.to_owned(), doublings);
        }
        result.map(|_| ())
    }

    async fn remove(&self, key: &str) -> Result<()> {
        self.init().await?;
        let prefixed_key = self.prefixed_key(key);
        let action = self
            .bucket
            .delete_object(Some(&self.credentials), &prefixed_key);
        self.store_request(Method::DELETE, action, None).await?;
        Ok(())
    }

    async fn exists(&self, key: &str) -> Result<bool> {
        self.init().await?;
        let prefixed_key = self.prefixed_key(key);
        let action = self
            .bucket
            .head_object(Some(&self.credentials), &prefixed_key);
        let response = self.store_request(Method::HEAD, action, None).await;
        match response {
            Ok(_) => Ok(true),
            Err(StoreError::DoesNotExist(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[async_trait]
impl Store for S3Store {
    async fn init(&self) -> Result<()> {
        self.init().await
    }

    async fn check(&self) -> Result<()> {
        self.check().await
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.get(key).await
    }

    async fn set(&self, key: &str, value: Vec<u8>) -> Result<()> {
        self.set(key, value).await
    }

    async fn remove(&self, key: &str) -> Result<()> {
        self.remove(key).await
    }

    async fn exists(&self, key: &str) -> Result<bool> {
        self.exists(key).await
    }
}

#[cfg(target_arch = "wasm32")]
#[async_trait(?Send)]
impl Store for S3Store {
    async fn init(&self) -> Result<()> {
        self.init().await
    }

    async fn check(&self) -> Result<()> {
        self.check().await
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.get(key).await
    }

    async fn set(&self, key: &str, value: Vec<u8>) -> Result<()> {
        self.set(key, value).await
    }

    async fn remove(&self, key: &str) -> Result<()> {
        self.remove(key).await
    }

    async fn exists(&self, key: &str) -> Result<bool> {
        self.exists(key).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::pending,
        io::{Read, Write},
        net::TcpListener,
        thread,
    };
    use tokio::{
        io::AsyncWriteExt,
        time::{sleep, timeout, Instant},
    };

    fn store_at(endpoint: String) -> S3Store {
        S3Store::new(S3Config {
            key: "key".to_owned(),
            endpoint,
            secret: "secret".to_owned(),
            token: Some("token".to_owned()),
            bucket: "bucket".to_owned(),
            region: "region".to_owned(),
            bucket_prefix: None,
            path_style: true,
        })
    }

    #[tokio::test]
    async fn check_asks_s3_every_time() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let store = store_at(format!("http://{}", listener.local_addr().unwrap()));
        thread::spawn(move || {
            for status in [
                "200 OK",
                "503 Down",
                "403 Forbidden",
                "404 Not Found",
                "200 OK",
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let _ = socket.read(&mut [0; 4096]).unwrap();
                write!(socket, "HTTP/1.1 {status}\r\nConnection: close\r\n\r\n").unwrap();
            }
        });

        // Only the first call sends a request.
        store.init().await.unwrap();
        store.init().await.unwrap();

        for expected in [
            "Connection error.",
            "Not authorized.",
            "Bucket does not exist.",
        ] {
            assert_eq!(store.check().await.unwrap_err().summary(), expected);
        }
        store.check().await.unwrap();
    }

    #[tokio::test]
    async fn connection_error_has_the_reason_but_not_the_signature() {
        // Nothing listens on this port.
        let store = store_at("http://127.0.0.1:1".to_owned());
        let error = store.init().await.unwrap_err().to_string();
        assert!(error.contains("(http://127.0.0.1:1/bucket/)"), "{error}");
        assert!(error.contains("tcp connect error"), "{error}");
    }

    /// S3 ignores the first requests, answers the next one with one of `parts` every 15 seconds, and
    /// ignores the others. It closes all connections after 20 minutes.
    async fn slow_store(ignored: usize, parts: &'static [&'static str]) -> S3Store {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let store = store_at(format!("http://{}", listener.local_addr().unwrap()));
        store._bucket_checked.set(()).unwrap();
        let s3 = async move {
            let mut sockets = Vec::new();
            for _ in 0..ignored {
                sockets.push(listener.accept().await.unwrap());
            }
            let (mut socket, _) = listener.accept().await.unwrap();
            for part in parts {
                sleep(Duration::from_secs(15)).await;
                socket.write_all(part.as_bytes()).await.unwrap();
            }
            pending::<()>().await;
        };
        tokio::spawn(timeout(Duration::from_secs(20 * 60), s3));
        // A paused clock jumps to the next timer without waiting for the network. This timer
        // makes it jump in small steps.
        tokio::spawn(async {
            loop {
                sleep(Duration::from_millis(100)).await;
            }
        });
        store
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_if_s3_does_not_answer() {
        let store = slow_store(0, &[]).await;

        let start = Instant::now();
        let error = store.get("key").await.unwrap_err().to_string();
        assert!(error.contains("No answer within 20s."), "{error}");
        assert_eq!(start.elapsed().as_secs(), 20);

        // A large document gets more time.
        for (key, size, limit) in [("small", 1_000, 20), ("large", 1_000_000, 40)] {
            let start = Instant::now();
            let error = store.set(key, vec![0; size]).await.unwrap_err();
            assert!(error.to_string().contains("timed out"), "{error}");
            assert_eq!(start.elapsed().as_secs(), limit);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn gives_an_upload_more_time_after_a_failure() {
        let store = slow_store(3, &["HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"]).await;
        for (key, saved, seconds) in [
            ("a", false, 20),
            ("a", false, 40),
            ("b", false, 20),
            ("a", true, 15),
            ("a", false, 40),
            ("a", false, 80),
            ("a", false, 160),
            ("a", false, 160),
            ("b", false, 40),
        ] {
            let start = Instant::now();
            assert_eq!(store.set(key, vec![0; 1_000]).await.is_ok(), saved);
            assert_eq!(start.elapsed().as_secs(), seconds);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn waits_while_s3_sends_a_document() {
        const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n";

        let store = slow_store(0, &[HEAD, "a", "b", "c"]).await;
        assert_eq!(store.get("key").await.unwrap().unwrap(), b"abc");

        let store = slow_store(0, &[HEAD, "a", "b"]).await;
        let start = Instant::now();
        let error = store.get("key").await.unwrap_err().to_string();
        assert!(error.contains("No answer within 20s."), "{error}");
        assert_eq!(start.elapsed().as_secs(), 3 * 15 + 20);
    }
}
