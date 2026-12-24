//! The bot's own copies of tagged files, in a private S3-compatible bucket.
//!
//! Files are named after their contents and never deleted, so replacing or
//! deleting a tag can't lose the picture.

use std::time::Duration;

use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use sha2::{Digest, Sha256};

use crate::bot::Error;
use crate::config::TagBucket;

/// The most Discord lets a bot upload to a server without boosts.
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;

const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq)]
pub struct StoredFile {
    pub key: String,
    /// The filename to post it with.
    pub name: String,
    /// The link that this is a copy of.
    pub url: String,
}

pub struct Store {
    bucket: Bucket,
    credentials: Credentials,
    http: reqwest::Client,
}

impl Store {
    pub fn new(config: &TagBucket, http: &reqwest::Client) -> Result<Self, Error> {
        Self::with_style(config, http, UrlStyle::VirtualHost)
    }

    fn with_style(
        config: &TagBucket,
        http: &reqwest::Client,
        style: UrlStyle,
    ) -> Result<Self, Error> {
        Ok(Self {
            bucket: Bucket::new(
                config.endpoint.parse()?,
                style,
                config.name.clone(),
                config.region.clone(),
            )?,
            credentials: Credentials::new(config.access_key_id.clone(), config.secret_key.clone()),
            http: http.clone(),
        })
    }

    /// Download `url` and keep a copy. The caller decides which URLs are safe to fetch.
    pub async fn copy(&self, url: &str, name: &str) -> Result<StoredFile, Error> {
        let bytes = download(&self.http, url).await?;
        let key = key(&bytes, name);
        let put = self
            .bucket
            .put_object(Some(&self.credentials), &key)
            .sign(TIMEOUT);
        self.http
            .put(put)
            .timeout(TIMEOUT)
            .body(bytes)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(reqwest::Error::without_url)?;
        Ok(StoredFile {
            key,
            name: name.to_string(),
            url: url.to_string(),
        })
    }

    pub async fn get(&self, key: &str) -> Result<Vec<u8>, Error> {
        download(&self.http, &self.link(key, TIMEOUT)).await
    }

    /// A link to the file that anyone can open until it expires.
    pub fn link(&self, key: &str, valid_for: Duration) -> String {
        self.bucket
            .get_object(Some(&self.credentials), key)
            .sign(valid_for)
            .into()
    }
}

/// Links can hold a signature, so they are left out of the errors.
async fn download(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, Error> {
    let mut response = http
        .get(url)
        .timeout(TIMEOUT)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(reqwest::Error::without_url)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        if bytes.len() + chunk.len() > MAX_FILE_BYTES {
            return Err("the file is over 10 MB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err("the file is empty".into());
    }
    Ok(bytes)
}

/// `<sha256>.<extension>`
fn key(bytes: &[u8], name: &str) -> String {
    let hash: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    match name.rsplit_once('.') {
        Some((_, ext))
            if (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            format!("{hash}.{}", ext.to_ascii_lowercase())
        }
        _ => hash,
    }
}

#[cfg(test)]
pub mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::routing::get;

    use super::*;

    type Files = Arc<Mutex<HashMap<String, Bytes>>>;

    /// A stand-in for both Discord (`/cdn/...`) and the bucket (`/tags/...`).
    async fn serve() -> (String, Files) {
        let files = Files::default();
        let app = Router::new()
            .route("/cdn/cat.PNG", get(|| async { "a cat" }))
            .route(
                "/cdn/big.png",
                get(|| async { vec![0; MAX_FILE_BYTES + 1] }),
            )
            .route(
                "/tags/{key}",
                get(|State(f): State<Files>, Path(k): Path<String>| async move {
                    let file = f.lock().unwrap().get(&k).cloned();
                    file.ok_or(StatusCode::NOT_FOUND)
                })
                .put(
                    |State(f): State<Files>, Path(k): Path<String>, body: Bytes| async move {
                        f.lock().unwrap().insert(k, body);
                    },
                ),
            )
            .with_state(files.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, files)
    }

    pub fn store(endpoint: &str) -> Store {
        let config = TagBucket {
            name: "tags".into(),
            endpoint: endpoint.into(),
            region: "auto".into(),
            access_key_id: "id".into(),
            secret_key: "secret".into(),
        };
        Store::with_style(&config, &reqwest::Client::new(), UrlStyle::Path).unwrap()
    }

    #[tokio::test]
    async fn copies_a_file_and_reads_it_back() {
        let (base, files) = serve().await;
        let store = store(&base);
        let file = store
            .copy(&format!("{base}/cdn/cat.PNG"), "cat.PNG")
            .await
            .unwrap();
        assert!(file.key.len() == 68 && file.key.ends_with(".png"));
        assert_eq!(store.get(&file.key).await.unwrap(), b"a cat");
        assert_eq!(files.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn refuses_missing_and_huge_files() {
        let (base, files) = serve().await;
        let store = store(&base);
        for path in ["gone.png", "big.png"] {
            assert!(
                store
                    .copy(&format!("{base}/cdn/{path}"), path)
                    .await
                    .is_err()
            );
        }
        assert!(files.lock().unwrap().is_empty());
        let error = store.get("nope.png").await.unwrap_err().to_string();
        assert!(!error.contains("X-Amz"), "{error}");
    }

    #[test]
    fn keys_are_safe() {
        assert!(key(b"x", "a.b/../c").chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(key(b"x", "a.png"), key(b"x", "b.PNG"));
    }
}
