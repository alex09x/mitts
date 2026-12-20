// Mitts Build — S3 remote cache
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use anyhow::{anyhow, ensure, Result};
mod profile;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use std::{env, io::Read, time::Duration};
use url::Url;

// HTTP errors may contain a presigned URL. Only expose codes and fixed messages.
#[derive(Debug)]
pub(crate) enum Failure {
    Http(u16),
    Transport,
    Invalid(&'static str),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(code) => write!(f, "HTTP {code}"),
            Self::Transport => f.write_str("connection interrupted or timed out"),
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for Failure {}

fn request(
    http: &ureq::Agent,
    signed: &Url,
    body: Option<&[u8]>,
) -> Result<ureq::Response, Failure> {
    for attempt in 0..3 {
        let result = match body {
            None => http.get(signed.as_str()).call(),
            Some(bytes) => http
                .put(signed.as_str())
                .set("If-None-Match", "*")
                .send_bytes(bytes),
        };
        match result {
            Ok(response) if response.status() == 200 => return Ok(response),
            Ok(response) => return Err(Failure::Http(response.status())),
            Err(ureq::Error::Status(409 | 429 | 503, _)) if attempt < 2 => {
                std::thread::sleep(Duration::from_millis(50 << attempt));
            }
            Err(ureq::Error::Status(code, _)) => return Err(Failure::Http(code)),
            Err(_) => return Err(Failure::Transport),
        }
    }
    Err(Failure::Transport)
}

pub(crate) struct Store {
    bucket: Bucket,
    credentials: Credentials,
    http: ureq::Agent,
    prefix: String,
}

fn valid(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

// Use the same three byte prefixes for GET and PUT. The full digest is the leaf.
fn object_key(kind: &str, hash: &str) -> Result<String> {
    ensure!(matches!(kind, "actions" | "cas"), "invalid S3 object kind");
    let [a, b, c] =
        super::cache_layout::levels(hash).ok_or_else(|| anyhow!("invalid S3 digest"))?;
    Ok(format!("{kind}/{a}/{b}/{c}/{hash}"))
}

impl Store {
    pub fn configured(
        namespace: &super::cache_namespace::Namespace,
        write: bool,
    ) -> Result<Option<Self>> {
        let mode = env::var("MITTS_S3_MODE").unwrap_or_default();
        match mode.as_str() {
            "" | "off" => return Ok(None),
            "read-only" if write => return Ok(None),
            "write-only" if !write => return Ok(None),
            "read-only" | "write-only" | "read-write" => (),
            _ => return Err(anyhow!("invalid S3 mode")),
        }
        let region = env::var("MITTS_S3_REGION")
            .or_else(|_| env::var("AWS_REGION"))
            .or_else(|_| env::var("AWS_DEFAULT_REGION"))?;
        let bucket = env::var("MITTS_S3_BUCKET")?;
        let root = env::var("MITTS_S3_PREFIX").unwrap_or_else(|_| "mitts".into());
        ensure!(
            valid(&bucket) && valid(&region) && root.split('/').all(valid),
            "invalid S3 namespace"
        );
        let (endpoint, style) = match env::var("MITTS_S3_ENDPOINT") {
            Ok(s) => (Url::parse(&s)?, UrlStyle::Path),
            Err(env::VarError::NotPresent) => (
                Url::parse(&format!("https://s3.{region}.amazonaws.com"))?,
                UrlStyle::VirtualHost,
            ),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none()
                && endpoint.path() == "/"
                && (endpoint.scheme() == "https"
                    || (endpoint.scheme() == "http"
                        && matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]")))),
            "S3 needs HTTPS or loopback"
        );
        let credentials = profile::load()?;
        Ok(Some(Self {
            bucket: Bucket::new(endpoint, style, bucket, region)?,
            credentials,
            http: agent(env::var_os("MITTS_S3_CA_BUNDLE").as_deref())?,
            prefix: format!("{root}/{}", namespace.prefix()),
        }))
    }

    pub fn get(&self, kind: &str, hash: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let path = format!("{}/{}", self.prefix, object_key(kind, hash)?);
        let signed = self
            .bucket
            .get_object(Some(&self.credentials), &path)
            .sign(Duration::from_secs(60));
        let response = match request(&self.http, &signed, None) {
            Err(Failure::Http(404)) => return Ok(None),
            result => result?,
        };
        let mut data = Vec::new();
        response
            .into_reader()
            .take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|_| Failure::Transport)?;
        ensure!(
            data.len() as u64 <= limit,
            Failure::Invalid("oversize object")
        );
        Ok(Some(data))
    }

    pub fn create(&self, kind: &str, hash: &str, bytes: &[u8]) -> Result<()> {
        let path = format!("{}/{}", self.prefix, object_key(kind, hash)?);
        let signed = self
            .bucket
            .put_object(Some(&self.credentials), &path)
            .sign(Duration::from_secs(60));
        match request(&self.http, &signed, Some(bytes)) {
            Ok(_) | Err(Failure::Http(412)) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

// Trust private certificate authorities only for this store. Registry requests
// and other clients retain their own trust settings.
fn agent(bundle: Option<&std::ffi::OsStr>) -> Result<ureq::Agent> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    use std::sync::Arc;
    let builder = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(10));
    let Some(path) = bundle else {
        return Ok(builder.build());
    };
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(std::path::Path::new(path))? {
        roots.add(cert?)?;
    }
    ensure!(!roots.is_empty(), "empty S3 CA bundle");
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(builder.tls_config(Arc::new(config)).build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn three_levels_preserve_the_entire_digest() {
        let hash = format!("0012ef{}", "a".repeat(58));
        for kind in ["actions", "cas"] {
            assert_eq!(
                object_key(kind, &hash).unwrap(),
                format!("{kind}/00/12/ef/{hash}")
            );
        }
        assert!(object_key("cas", "0012").is_err());
        assert!(object_key("actions", &"é".repeat(32)).is_err());
    }

    #[test]
    fn stalled_request_does_not_disclose_the_signed_url() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let store = Store {
            bucket: Bucket::new(
                Url::parse(&endpoint).unwrap(),
                UrlStyle::Path,
                "cache",
                "us-east-1",
            )
            .unwrap(),
            credentials: Credentials::new_with_token("fixture", "fixture", "temporary"),
            http: ureq::AgentBuilder::new()
                .timeout(Duration::from_millis(100))
                .build(),
            prefix: "test".into(),
        };
        let error = store.get("actions", &"0".repeat(64), 100).unwrap_err();
        assert_eq!(error.to_string(), "connection interrupted or timed out");
    }

    #[test]
    fn retry_conflict_then_accept_existing_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let store = Store {
            bucket: Bucket::new(url, UrlStyle::Path, "cache", "us-east-1").unwrap(),
            credentials: Credentials::new("fixture", "fixture"),
            http: agent(None).unwrap(),
            prefix: "pilot".into(),
        };
        let server = std::thread::spawn(move || {
            for code in [409, 503, 412] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = BufReader::new(&stream);
                let mut start = String::new();
                request.read_line(&mut start).unwrap();
                let expected = format!("PUT /cache/pilot/cas/ab/ab/ab/{}?", "ab".repeat(32));
                assert!(start.starts_with(&expected));
                let mut conditional = false;
                loop {
                    let mut line = String::new();
                    assert_ne!(request.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    conditional |= line.trim().eq_ignore_ascii_case("if-none-match: *");
                }
                assert!(conditional);
                let mut data = [0; 4];
                request.read_exact(&mut data).unwrap();
                assert_eq!(&data, b"test");
                write!(
                    stream,
                    "HTTP/1.1 {code} Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        store.create("cas", &"ab".repeat(32), b"test").unwrap();
        server.join().unwrap();
    }
}
